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
- The `subscribePatches` stream gap ([packages/sdk/src/connection.ts:127](../packages/sdk/src/connection.ts)) is the piece that turns "browser calls capsule" into "browser observes capsule state changes." Ranked high on the near-term list precisely because A depends on the browser observing capsule state reactively.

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
- **Sync surfaces read from in-memory projections.** Reactive layers (Elena signals, React state) subscribe to typed streams on generated clients and expose sync reads over the resulting local projection. The stream mechanism (`subscribePatches` today, generic once the codec has TAG_STREAM) is the load-bearing piece — see [packages/sdk/src/connection.ts:127](../packages/sdk/src/connection.ts).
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

---

## D-004 — Reactive integration: SDK-owned `Projection<T>` primitive, adapter-thin wrappers

**Status:** accepted, 2026-08-03
**Affects:** [vela-framework.md](./vela-framework.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)
**Depends on:** [D-001](#d-001), [D-003](#d-003)

### Decision

`@wasmos/sdk` exposes a framework-neutral `Projection<T>` primitive. It maintains an in-memory value from a typed stream on a generated client, exposes a synchronous `.value` accessor, and offers a `subscribe(listener)` method with the exact contract React's `useSyncExternalStore` expects. Framework adapters wrap this primitive into their idiom; they do not reimplement the stream-to-state transform.

```typescript
// In @wasmos/sdk (conceptual — real signature follows codec shape).
interface Projection<T> {
  readonly value: T;                // sync read of the current projection
  subscribe(listener: () => void): () => void;  // returns unsubscribe
  readonly ready: Promise<void>;    // resolves after initial snapshot
  readonly error: unknown | null;   // set if the stream faulted
}

// Generated typed client exposes projection factories from its streams.
const counter = await Counter.attach("counter-1");
const view = counter.subscribe();   // Projection<CounterState>
```

Adapters are then a few lines each:

- **React:** `useProjection(view)` = `useSyncExternalStore(view.subscribe, () => view.value)`.
- **Vue:** `useProjection(view)` returns a `customRef` that tracks on read and triggers on `subscribe`.
- **Svelte:** the projection is returned as a `Readable<T>` — Svelte's store contract is literally `{ subscribe }`.
- **Elena:** the projection is exposed as an Elena signal that dispatches through the same `subscribe` callback.

### Closed alternatives

- **Option A — adapter-owned projections; SDK exposes only the raw async iterable.** Rejected. The load-bearing logic (initial-snapshot replay, patch application, gap recovery, dedup between overlapping subscribers, teardown) is identical across React/Vue/Svelte/Elena. Reimplementing it four times is both duplicated code and a guaranteed divergence in edge-case behavior. The React adapter's `startPump` shape from `@wasmos/elena` already demonstrates the transform is non-trivial; forcing every adapter to own it is a cost with no benefit.
- **Option C — first-party Elena signals as the common projection.** Rejected. Elena signals are a fine adapter target but a poor lowest-common-denominator: their tracking model (fine-grained, push-based, automatic dependency capture) is a superset of what React/Vue/Svelte need, and importing Elena into `@wasmos/sdk` couples every framework adapter to a WasmOS-specific reactive primitive. Elena stays a peer adapter, not the reactive substrate.

### Consequences

- **The stream-to-state transform lives in one place.** `Projection<T>` is where snapshot-then-patch replay, `subscribePatches` gap handling, and refcount-driven stream teardown are implemented. Fixing a bug there fixes it for every framework at once.
- **Adapters shrink dramatically.** `@wasmos/react`'s current `useWasmOSSession` + `WasmOSView` shape (which owns the pump, the patcher, the callbacks, and the effect lifecycle) collapses into `useProjection(view)` + `<WasmOSView projection={view} />`. Cross-framework parity becomes trivial to test.
- **`useSyncExternalStore` is the target contract.** The `subscribe(listener)` signature is deliberately React's — Vue's `customRef` and Svelte's `Readable` are both structurally compatible with it. Picking this shape costs the non-React adapters nothing and buys React's adapter a first-party primitive designed for exactly this use case.
- **Consistent with async-first from [D-001](#d-001).** `Projection<T>` is created by an async call on the typed client; the initial `.value` is only defined after `await projection.ready`. Sync surfaces (`.value`, framework reactivity reads) always read from the in-memory projection the async layer maintains — the same shape D-001's "capsule owns activity, browser owns projection" rule already prescribes.
- **`startPump` gets absorbed.** Today's `@wasmos/elena` `startPump` is doing the projection's job for the DOM-patcher case: consuming `subscribePatches`, calling `applyPatch`, forwarding `onGap`/`onFatal`. Once `Projection<T>` exists, `startPump` becomes a specialization — a projection whose `.value` is "the current DOM state" and whose subscriber is "the patcher's apply loop." No behavior change; smaller surface.

### Consequences for what's already built

- `packages/sdk/src/connection.ts:148` — `subscribePatches()` is the raw stream that a `Projection<DomState>` would subscribe to. The `TAG_STREAM` codec work already landed to make this possible; `Projection<T>` is the layer on top.
- `@wasmos/react`'s `WasmOSView` (`packages/react/src/index.tsx:127`) is the pattern this decision generalizes. Under D-004 the component becomes `<Projection projection={p} render={dom => …}/>` (or similar) and the effect body loses the pump-management responsibility.
- `@wasmos/elena`'s `startPump` (`packages/elena/src/pump.ts:19`) stays as the DOM-patcher specialization; it just moves behind the `Projection<T>` interface.

### Amendment (2026-08-04): fault-surfacing ergonomics

The initial design routed faults only through `.error` inspection after a subscriber notification. Refactoring `@wasmos/elena`'s mixin onto `createProjection` surfaced the rough edge: mid-stream faults (after `.ready` resolves) were reachable only by re-inspecting `.error` inside every subscriber callback, and `ready.then` missed anything that faulted post-first-update.

Two additions close the gap without changing the primary contract:

- `createProjection({ ..., onError: (err) => ... })` — construction-side callback that fires once when the stream throws, before subscribers are notified. Callback-shaped counterpart to `onUpdate`; the natural home for adapters that already have an ambient error-routing sink (React `useWasmOSSession`'s `setState({ error })`, Elena mixin's `setError(host)`).
- `projection.faulted: Promise<unknown>` — resolves ONCE with the error value if the stream throws; stays pending on clean end. Promise-shaped counterpart to `.ready`; consumers who want to await either outcome do `Promise.race([faulted, ready])` and then inspect `.error` to disambiguate.

Both are additive — old consumers keep working. `startPump` (packages/elena/src/pump.ts) and the mixin (packages/elena/src/mixin.ts) now use `onError` and no longer close over the projection to check `.error` in a `ready.then` continuation.

---

## D-005 — Component lifecycle: idempotent session keys with refcounted release

**Status:** accepted, 2026-08-03
**Affects:** [vela-framework.md](./vela-framework.md), [packages/sdk/src/handle.ts](../packages/sdk/src/handle.ts), [packages/react/src/index.tsx](../packages/react/src/index.tsx)
**Depends on:** [D-001](#d-001), [D-003](#d-003), [D-006](#d-006)

### Decision

Sessions are identified by a caller-supplied key derived from `(component, projection, params)` under the identity rules of [D-006](#d-006). `@wasmos/sdk` exposes a new primitive:

```typescript
interface WasmOSHandle {
  // Existing: creates a fresh session unconditionally.
  mountView(req: MountRequest): Promise<ViewConnection>;

  // New: coalesces concurrent and repeat mounts on the same key.
  // Returns the same ViewConnection to every caller holding the key;
  // increments an internal refcount. Callers release with detach()
  // or by dropping the ViewConnection (Symbol.dispose).
  mountViewIdempotent(key: string, req: MountRequest): Promise<ViewConnection>;
}
```

Semantics:

- **Same key → same session, always.** A second `mountViewIdempotent(key, req)` while the first is in flight returns the same `Promise<ViewConnection>`. After it resolves, further calls with the same key return the resolved session without re-issuing a mount.
- **Refcount-driven teardown.** Each successful attach increments the refcount; each `.detach()` (or `Symbol.dispose`) decrements it. Zero triggers a delayed detach (matching the existing "retain after detach" policy the O5 sweeper enforces server-side), not an immediate drop — so an unmount-then-remount within the sweep window reattaches to the same session.
- **In-flight cleanup is safe.** If the caller unmounts before the mount resolves, the refcount decrement is queued; the mount still completes so any concurrent caller with the same key gets a live session, and the queued decrement runs on resolve. No cancellation on the wire.
- **Key derivation is the adapter's job.** `useWasmOSSession(config)` computes `JSON.stringify(config)` (or an equivalent stable canonicalization) and calls `mountViewIdempotent(key, req)`. The key is opaque to the SDK.

### Closed alternatives

- **Option A — keep sessions caller-scoped-ephemeral; fix the guard some other way.** Rejected. The wasm-cm cross-instance-nesting guard is doing its job — it's telling us two overlapping mounts on the same component instance is a semantically undefined operation. "Fix the guard" means either serializing mounts (which still creates two sessions for what the caller conceptually asked for once) or per-component queues (which hides the mistake but doesn't answer "which of the two sessions is the one my re-rendered component should use"). Under React's model, a hook re-run with the same config is asking about the same conceptual thing; producing two sessions is the actual bug.
- **Option C — component-instance-scoped sessions with cancellation tokens.** Rejected. Cancellation solves StrictMode's double-invoke (the second effect cancels the first mid-flight) but doesn't solve HMR (the whole tree re-renders, every session is torn down and rebuilt), doesn't solve route re-mount (same session logically, wire cost paid again), and doesn't solve tab-visible-then-hidden-then-visible patterns. Idempotent keys handle all four uniformly; cancellation tokens handle only the first.

### Consequences

- **StrictMode-safe by construction.** React's double-invoke calls `mountViewIdempotent(key, req)` twice with identical keys; the second call gets the same promise as the first; the first cleanup decrements the refcount to 1, the second attach increments it back to 2; final unmount decrements to 0 and triggers the sweep. No cross-instance-nesting guard trip because the underlying `mountView` fires exactly once per key.
- **HMR-friendly.** A re-imported hook with unchanged config produces the same key, reattaches to the live session. Fast refresh preserves projection state across edits to unrelated code.
- **The `// StrictMode is intentionally OFF` comment goes away.** `examples/counter-react/src/main.tsx:28` gets to enable StrictMode. That comment currently points at this decision as its blocker.
- **Session identity is unambiguous.** The refcount lives on `WasmOSHandle`; the key namespace is per-handle (i.e. per-browser-shell); [D-006](#d-006) governs how the key on the wire maps to a capsule-side instance. The two decisions compose cleanly: D-005 owns "when do we send a mount request," D-006 owns "what does the capsule do with the identity we send."
- **Explicit `mountView` stays.** For callers that genuinely want a fresh session (parallel views of the same component with the same params, testing, admin tools), the non-idempotent primitive remains. Adapters just use the idempotent one by default.

### Consequences for what's already built

- `packages/sdk/src/handle.ts:81` — `mountView` gains a sibling `mountViewIdempotent`; the existing method is unchanged. The `instanceByComponent` cache stays; a new `sessionByKey` map holds the refcounted promises.
- `packages/react/src/index.tsx:66` — `useWasmOSSession`'s effect switches from `handle.mountView(req)` to `handle.mountViewIdempotent(configKey, req)` and its cleanup switches from "leave addressable" to "call `session.detach()`" (the refcount handles the retain-after-detach semantics centrally).
- `examples/counter-react/src/main.tsx:34` — `<StrictMode>` gets turned back on; the explanatory comment gets deleted.

---

## D-006 — Instance identity: caller-supplied logical name, capsule-scoped authority

**Status:** accepted, 2026-08-03
**Affects:** [vela-capsules.md](./vela-capsules.md), [vela-framework.md](./vela-framework.md)
**Depends on:** [D-001](#d-001), [D-003](#d-003)

### Decision

`Counter.attach("counter-1")` sends the caller-supplied string `"counter-1"` to the capsule as a **logical instance name**. The capsule scopes that name under the calling session's capability domain and resolves it to a capsule-side instance: `(logical-name, security-scope) → instance`. The capsule is the sole authority on which logical names in which scopes resolve to which instances.

- **First attach on an unknown name creates the instance** — the capsule spins up a fresh capsule-side instance under `(name, scope)` and returns a handle.
- **Subsequent attaches on the same `(name, scope)` return the same instance** — from the same tab, from another tab in the same session, or from a resumed capsule after Continuity migration.
- **The scope is per-user by default.** Because [D-001](#d-001) puts one capsule per user, `("counter-1", user=42)` and `("counter-1", user=17)` are two different instances in two different capsules. Cross-user collisions are structurally impossible.
- **Cross-scope sharing is opt-in.** A capsule can explicitly export an instance to another capability domain (multi-user collaborative counter, session-shared workspace). Not needed near-term; the primitive that expresses it is deferred.

### Closed alternatives

- **Option A — caller-supplied opaque string keys, capsule remembers verbatim.** Rejected as the whole story. Verbatim caller-supplied identity is the *ergonomic* half of the recommendation, but omitting the scope means either (a) the capsule leaks instances across users (impossible under D-001's one-capsule-per-user model, but the API shouldn't rely on that invariant to be safe) or (b) collisions inside a capsule between unrelated features are the caller's problem to prevent by string-mangling their keys. The two-tier model preserves the ergonomics and makes the scope structural.
- **Option B — capsule-generated ids returned from mount, passed back on attach.** Rejected. Breaks the "attach the same instance from a different tab" story cold: the second tab has no way to obtain the id without a side channel (URL fragment, localStorage, server round-trip to a name-to-id table). At that point the capsule is running a name registry anyway — Option 4 just makes that registry the primary API rather than a hidden mechanism.
- **Option C — session-scoped local ids only meaningful within one browser session.** Rejected. Rules out multi-tab shared state (the counter demo's obvious next-user-story: "increment in tab A, watch tab B tick"), rules out cross-device continuation (the whole point of Continuity from [D-001](#d-001)), and forces every application to reinvent instance sharing on top of a primitive that refuses to help.

### Consequences

- **`Counter.attach("counter-1")` means "give me the counter I call 'counter-1' in my capability domain."** The caller writes the name they'd write in a filesystem path or a database row key; the capsule enforces where that name lives.
- **Multi-tab shared instances happen for free.** Two tabs in the same browser session are both talking to the same per-user capsule (per [D-001](#d-001)); both `.attach("counter-1")` calls resolve to the same `(name, user-scope)` pair; both see the same live projection. No app-level plumbing.
- **Continuity resumes correctly.** After the capsule migrates, `("counter-1", user=42)` still identifies the same instance because both `name` and `scope` are stable across migration. The capsule's instance registry moves with it.
- **Composes with [D-005](#d-005).** D-005's session key is the browser-shell-side handle identity; D-006's `(logical-name, scope)` is the capsule-side instance identity. The wire path is: idempotent mount → same session per key → capsule resolves the request to `(name, scope)` → same instance per name-in-scope. Two independent caches, one on each side of the wire, agreeing about identity end-to-end.
- **Capability enforcement is where it already lives.** The capsules doc's "runtime never grants capabilities outside the user's security domain" applies verbatim: the scope in `(name, scope)` is exactly the security domain the runtime already knows about; instance identity piggybacks on the capability grant.

### Follows-from

- **Cross-scope instance export is deferred.** The primitive for "capsule A publishes `('shared-doc-42', workspace=99)` to capsule B" is a future decision. Shape is likely a capsule-side capability grant plus a WIT method that publishes an instance under a shared scope. Not blocking; near-term applications don't need it.
- **Attach-without-name is a legitimate variant.** `Counter.attach()` with no argument means "give me a fresh anonymous instance scoped to this session"; the capsule generates a name that lives only for the caller's session. Cheap to add on top; noted here so the API doesn't ossify against it.
- **Instance-registry inspection is a diagnostic-tool concern.** `wasmos.instances()` (list all `(name, scope)` pairs the current capsule knows about) is useful for `@vela/dev` inspection but shouldn't be a first-class SDK method — capsule internals belong behind a diagnostic capability.

---

## D-007 — Framework adapter fit tiers: clean / contested / shim

**Status:** accepted, 2026-08-04 (revised 2026-08-04 — Datastar removed; Tier 2 reframed as "not shipped")
**Affects:** [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md), [vela-framework.md](./vela-framework.md), [packages/angular/](../packages/angular/), [packages/htmx/](../packages/htmx/)
**Depends on:** [D-003](#d-003), [D-004](#d-004)

### Decision

Peer-framework adapters over `@wasmos/sdk` sort into **three fit tiers** based on how cleanly the framework's reactive primitive and DOM-ownership model map onto `Projection<T>` + `DomPatcher`. The tier is a property of the framework, not a quality bar on the adapter. Tiers 1 and 3 ship; Tier 2 does not — a framework that lands there gets no adapter, and the reason gets recorded so consumers understand the mismatch.

**Tier 1 — Clean fit.** React, Vue, Svelte, Elena, Angular.
- Framework's reactive primitive maps 1:1 onto `Projection<T>`: `useSyncExternalStore` (React), `customRef` (Vue), `Readable` (Svelte), Elena signal, Angular `signal()`.
- Framework does not fight `DomPatcher` for the mount subtree.
- Adapter is thin: `useProjection(view)` / `projectionSignal(view)` / `projectionAsStore(view)` — a handful of lines each.
- The generic pattern from [D-004](#d-004) works verbatim; the only per-framework bit is the reactivity-primitive constructor.

**Tier 2 — Contested fit; NOT SHIPPED.** *No current occupants.* Datastar was evaluated here and dropped.
- The failure mode: framework's reactive primitive maps well onto `Projection<T>` (Datastar signals are structurally close to what D-004 prescribes) **but** its DOM binders (`data-text`, `data-bind`, `data-on-*`) expect to own the template that `DomPatcher` already owns.
- The mount root is contested. Any adapter must either (a) cede DOM authority to the framework's binders — at which point wasmos is a state backend, not a UI substrate, and DomPatcher is bypassed entirely — or (b) confine the framework to sibling elements outside the patched subtree, at which point consumers get none of the declarative binders they picked the framework for.
- Neither compromise is honest. Ship no adapter; a future framework that lands here gets the same answer until either the framework grows a mount-region opt-out or we decide to expose a signal-source mode as a separate substrate strategy (not an adapter).
- **Datastar specifically:** shipped in `eea37b8` as a partial-fit adapter, evaluated, and removed. The declarative binders on the mount root are the reason consumers pick Datastar; a "siblings only" workaround cedes that. See the removal commit for the write-off.

**Tier 3 — Shim fit.** HTMX (today's canonical example).
- No shared reactive primitive: HTMX's model is "server sends HTML fragments over HTTP on user event," which doesn't map onto a client-side projection stream at all — and therefore doesn't contest the mount subtree either.
- Ship a **pragmatic** extension (`hx-ext="wasmos"` + `hx-wasmos-component/projection/param:*/command/arg:*`) that reuses HTMX's declarative attribute ergonomics, plus an imperative `mountWasmosView(root, config)` escape hatch. The transport is `@wasmos/sdk`, not HTTP — `DomPatcher` owns the subtree, HTMX contributes attribute vocabulary and event delegation.
- Do **not** attempt to translate `hx-get` → `UiCommand`. That would force HTMX consumers to author WIT components instead of server routes, defeating the reason they picked HTMX. A partial impedance-match adapter is honest; a fake first-class adapter is not.
- Why Tier 3 ships and Tier 2 doesn't: HTMX's substrate is orthogonal to ours, so there's no compromise — its shim contributes vocabulary without displacing anything. A Tier-2 framework's substrate overlaps ours, which is precisely why every integration path requires giving something up.

### Closed alternatives

- **Uniform "first-class adapter" bar.** Rejected. Ship the framework-native surface consumers already expect, or refuse to ship. Building a full translation layer for every framework is significant work whose consumers would then have to unlearn their framework's usual idioms.
- **Ship contested-tier adapters anyway with the workaround documented.** *Previously the accepted position, now rejected.* Shipped and validated with Datastar; the "siblings-only" workaround turned out to cede exactly the ergonomic that motivates picking that framework. Consumers who read the README and used the adapter got a lesser Datastar than they'd get standalone; consumers who didn't read it hit the mount-root contest silently. Both failure modes are worse than "no adapter, here's why."
- **Publish the taxonomy in a strategy doc rather than as a decision.** Rejected as the wrong home. The rule "audit fit before promising deep integration" is a design constraint on future adapters — same shape as D-004's "reactive integration lives in one place" — and belongs where PRs go for existing patterns.

### Consequences

- **Fit-tier audit is required before any new adapter lands.** Two questions, in order: (1) does the framework's reactive primitive map onto `Projection<T>` without adapter-side pumping? (2) does the framework compete with `DomPatcher` for the mount subtree? Both "yes" → Tier 1, ship. First "yes" + second "yes" → Tier 2, do not ship. First "no" → Tier 3, ship as a shim. The tier determines whether an adapter exists at all and, if so, what shape it takes.
- **Shim-tier packages MUST document their tier in the package `README.md`.** The tier, the substrate-level reason for the shim shape, and the workaround pattern (HTMX: no `hx-get` translation, use `hx-wasmos-*`) are load-bearing — consumers who miss them build against a false premise. Clean-fit packages MAY document the tier for symmetry but are not required to.
- **No public API changes.** `Projection<T>` and `DomPatcher` are unchanged; `@wasmos/sdk`'s surface is unchanged. Future adapters get their shape from their tier; the substrate under them is the same.
- **Strategy claim narrowed, not retracted.** [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)'s "one substrate drives any adapter" holds for frameworks that don't contest the mount subtree. Frameworks that do contest it aren't served by an adapter at all — the substrate is available directly through `@wasmos/sdk` for consumers who want to hand-roll an integration, but no first-party wrapper ships.
- **Angular wart: JIT-at-runtime.** `@wasmos/angular` ships plain tsc-compiled decorator metadata rather than ng-packagr AOT output, so consumers must `import "@angular/compiler";` in their `main.ts` for Angular to instantiate any `@Injectable` from the shipped bytes. This is a build-pipeline shortcut, not a design choice — Angular is a clean Tier-1 fit at the adapter level.

### Consequences for what's already built

- [packages/react/src/index.tsx](../packages/react/src/index.tsx), [packages/vue/src/index.ts](../packages/vue/src/index.ts), [packages/svelte/src/index.ts](../packages/svelte/src/index.ts), [packages/elena/src/index.ts](../packages/elena/src/index.ts), [packages/angular/src/index.ts](../packages/angular/src/index.ts) — Tier 1. Nothing to change; the thin wrapper shape is exactly what the tier prescribes.
- `packages/datastar/` — **removed.** Shipped as Tier 2 in `eea37b8`, evaluated against the fit-tier audit, and dropped in the revision commit. The removal is the follow-through on this decision's "Tier 2 does not ship" rule.
- [packages/htmx/src/index.ts](../packages/htmx/src/index.ts) — Tier 3. The SCOPE / FIT block already spells out why `hx-get → UiCommand` was rejected; [packages/htmx/README.md](../packages/htmx/README.md) restates it and links here.
- [examples/counter-angular/src/main.ts](../examples/counter-angular/src/main.ts) — the `import "@angular/compiler";` comment stays; `packages/angular/README.md` documents it as a known wart.

### Follows-from

- **Adapter-shape reviews reference this decision.** A PR that adds `@wasmos/<framework>` is expected to state its tier in the PR description; reviewers check the tier against the two audit questions before accepting.
- **Tier upgrades and demotions are possible.** A Tier-3 adapter can graduate to Tier 1 if the framework grows a compatible reactive primitive. A Tier-1 adapter can be demoted to Tier 2 (and dropped) if the framework's DOM model changes to contest the mount subtree. Datastar's own history — Tier 2 shipped, Tier 2 dropped — is the template for how a reevaluation flows.
- **Documentation lives in the package, not the decision doc.** Future shim-tier adapters add their own `README.md` referencing D-007; this file doesn't grow a per-adapter section for each new one.

---

## D-008 — SSR renderer + hydration wire shape

**Status:** accepted, 2026-08-04
**Affects:** [PLAN.md](../PLAN.md), [vision-elena-wasmos.md](./vision-elena-wasmos.md), [vela-framework.md](./vela-framework.md), future `crates/wasmos-ui-ssr/`, future `packages/ssr/`, [packages/sdk/src/handle.ts](../packages/sdk/src/handle.ts), [packages/dom-patcher/src/patcher.ts](../packages/dom-patcher/src/patcher.ts)
**Depends on:** [D-001](#d-001), [D-004](#d-004), [D-005](#d-005), [D-006](#d-006)

### Decision

Phase 2 SSR is a **server-side render pass** that produces two coupled artifacts — an HTML string for the first paint and a JSON **resume descriptor** for the browser hydrator — plus a new `hydrate(root, resumeDescriptor)` SDK method that attaches a `ViewConnection` to the pre-rendered subtree without re-fetching the initial snapshot and without minting a fresh capsule-side instance.

The server render runs the same guest component the browser would, on the same `wasmos:ui/reactive-view@0.1.0` WIT surface, via a new `crates/wasmos-ui-ssr/` crate that mirrors `wasmos-ui-runtime` but replaces the long-lived session actor with a one-shot render actor. The browser bridge is a **long-lived subprocess** speaking framed JSON over stdio; NAPI is a Phase-3 optimization.

#### 1. What server-render produces

For one mount request, the SSR renderer returns:

```typescript
interface RenderedView {
  /** Fragment HTML the server writes into its response body. */
  html: string;
  /** JSON envelope the server embeds in the same document
   *  (typically <script type="application/json" id="wasmos-resume">…</script>)
   *  or ships alongside for the hydrator to consume. */
  resumeDescriptor: ResumeDescriptor;
}

interface ResumeDescriptor {
  /** Envelope schema version. Bump on any backward-incompatible field
   *  change. Hydrator refuses unknown majors. */
  envelope: "wasmos-ssr/1";

  /** Mount identity — what the browser will attach to. */
  component: string;         // WIT component ident, e.g. "counter@1.2.3"
  projection: string;        // projection name from the mount request
  parameters: Array<{ name: string; value: string }>;
  /** D-006 logical instance name. REQUIRED in the descriptor — SSR
   *  without a stable name defeats "browser attaches to the same
   *  capsule-side instance the server used." Server-generated when
   *  the caller doesn't supply one. */
  instanceName: string;

  /** ViewMetadata the guest returned from `metadata()`. */
  view: {
    id: string;              // view-id assigned by the runtime
    applicationInstance: string;
    version: string;         // u64 as decimal string (JSON-safe)
    placement: string;
  };

  /** Node-id table — flat list, document order matching the HTML the
   *  server emitted. Element node-ids appear as `data-wnid="…"` on the
   *  corresponding element; text node-ids appear as bracketing DOM
   *  comments `<!--wnid:X--> … <!--/wnid:X-->`. The hydrator uses this
   *  list to rebuild `DomPatcher`'s NodeCache by walking the emitted
   *  subtree. */
  nodes: Array<{ id: string; kind: "element" | "text" }>;

  /** How the browser reaches the capsule that owns `instanceName`. Two
   *  shapes today; more when Phase 3 transport lands. */
  capsule:
    | { kind: "in-page" }                          // Phase 2 default: same
                                                   // runtime-guest the browser
                                                   // already boots.
    | { kind: "remote"; url: string; auth: string }; // Phase 3.

  /** Optional integrity check — SHA-256 of the canonicalized snapshot
   *  the server rendered from. Hydrator compares against a fresh
   *  snapshot on divergence-detection paths (dev-mode only). */
  snapshotHash?: string;
}
```

Node identity is materialized in the HTML two ways:

- **Elements** carry a `data-wnid="<node-id>"` attribute. `DomPatcher`'s existing NodeCache is populated by walking the root subtree once and reading these attributes; the walker's cost is O(nodes) with no allocation churn.
- **Text nodes** are bracketed by comment markers `<!--wnid:t42-->hello<!--/wnid:t42-->`. Text nodes cannot carry attributes; comment markers are DOM-safe, invisible to rendering, and preserved through browser HTML parsing. Same pattern React uses for suspense fences.

#### 2. What the browser does with it

New method on `WasmOSHandle`:

```typescript
interface WasmOSHandle {
  // existing…
  mountView(req: MountRequest): Promise<ViewConnection>;
  mountViewIdempotent(key: string, req: MountRequest): Promise<ViewConnection>;
  resumeView(req: ResumeViewRequest): Promise<ViewConnection>;

  // D-008: attach to a server-rendered subtree.
  hydrate(root: HTMLElement, descriptor: ResumeDescriptor): Promise<ViewConnection>;
  hydrateIdempotent(key: string, root: HTMLElement, descriptor: ResumeDescriptor): Promise<ViewConnection>;
}
```

Semantics:

- **No initial-snapshot round trip.** The descriptor's `view.version` is the version the pre-rendered HTML corresponds to. The hydrator constructs a `DomPatcher` via a new static `DomPatcher.hydrate(root, viewMeta, nodeIdMap)` that **adopts** the existing DOM subtree rather than replacing it — `NodeCache` is rebuilt from the DOM walk (elements by `data-wnid`, text nodes by their bracketing comments), and `committedVersion`/`queuedVersion` are seeded from the descriptor. No `snapshot()` guest call is made.
- **No fresh instance creation.** The `ViewConnection` is opened with `MountRequest.instanceName = descriptor.instanceName`. Under D-006, the capsule resolves `(instanceName, scope)` and returns the same instance the server used — the very "second attach on a known name returns the same instance" clause. This is why `instanceName` is REQUIRED in the descriptor: hydration is structurally a second attach.
- **Patch stream starts at `view.version + 1`.** Server may have advanced the capsule's state between render and hydrate; the runtime replays via the existing gap-detection path (`patch-gap-info` in `view-error`, followed by `resynchronize`). Small drift is expected; large drift falls back to full snapshot replacement — same code path as a mid-session resync.
- **Composes with D-005.** `hydrateIdempotent(key, root, descriptor)` uses the same `sessionByKey` cache as `mountViewIdempotent`. React StrictMode-double-invoke and HMR give hydration the same refcounted teardown story mount gets. The first call opens the ViewConnection; the second short-circuits to the cached one; refcount + retain-after-detach are unchanged.
- **Composes with D-006.** `descriptor.instanceName` becomes the wire-level identity; the capsule's `(name, scope)` registry does the resolution work. Cross-tab hydration (two tabs both hydrating the same SSR response) converges on the same capsule instance for free — no new mechanism.

#### 3. The server-side runtime shape

`crates/wasmos-ui-ssr/`:

- **Shared engine + linker + resolver + component cache with `wasmos-ui-runtime`.** The two crates depend on a common `wasmos-ui-runtime-core` (extracted from today's `runtime.rs` bootstrap path) so a process hosting both — the eventual Phase-3 capsule that renders on-demand — pays engine startup once.
- **Render actor, not session actor.** Where `wasmos-ui-runtime`'s session actor enters `store.run_concurrent` and stays inside it for the session's lifetime, the SSR render actor enters `run_concurrent`, calls `mount → metadata → snapshot`, serializes the returned `ViewSnapshot` to HTML + descriptor, and then either:
  - **Detaches immediately** (`retain=none`) — the capsule-side instance survives (per D-006's "first attach on unknown name creates; subsequent return same"), but no view session hangs open on the server. This is the default: cheapest per-render, browser hydrate later re-opens a session against the still-live instance.
  - **Holds warm** (`retain=<duration>`) — session stays open for a short window so the hydrating browser's patch stream picks up any diffs the capsule emitted between render and hydrate without a full resync. Opt-in for high-churn views.
- **No streaming session, no `subscribe-patches` consumer.** SSR consumes exactly one `snapshot()` call and never `subscribe-patches`. This means the SSR crate needs no `PatchConsumer` and no outbound patch mpsc; it's structurally a subset of `wasmos-ui-runtime`.
- **HTML emitter walks the flat subtree once.** Given `ViewSnapshot { tree: Subtree }`, a serializer produces HTML by resolving `element-node.children` node-id references against `subtree.nodes`. Element open tags include `data-wnid`; text nodes are bracketed with `<!--wnid:…-->` comments. Namespaces are honored (SVG, MathML) via a well-known set; unknown namespaces fall through to plain elements without namespace prefix (SSR isn't the place to invent XML). Attributes are HTML-escaped; text content is HTML-escaped; comments are stripped from allowed text-content (patch validator already forbids them in incoming subtrees, so this is defense-in-depth).
- **Public API:**

  ```rust
  pub struct SsrRuntime { /* Arc-wrapped inner */ }

  impl SsrRuntime {
      pub fn builder() -> SsrRuntimeBuilder;
      pub async fn render(&self, req: MountRequest) -> Result<RenderedView, RuntimeError>;
      pub async fn shutdown(&self) -> Result<(), ShutdownError>;
  }

  pub struct RenderedView {
      pub html: String,
      pub descriptor: ResumeDescriptor, // serde-serializable
  }
  ```

  Errors follow `wasmos-ui-runtime`'s `RuntimeError` variants verbatim — `RuntimeError::View(ViewError::…)` for guest-reported failures, `RuntimeError::internal(...)` for wasmtime-level. Callers get one error type across mount, render, and hydrate.

- **Streaming render (optional, Phase-2b).** For very large snapshots, a `render_stream(req) -> impl Stream<Item = RenderChunk>` variant emits `RenderChunk::Head { descriptor, opening_html }`, then `RenderChunk::Body { html_fragment }`, then `RenderChunk::Tail { closing_html }`. Not required for the initial deliverable; the shape is reserved so adding it later doesn't bump the crate's semver.

#### 4. Bridge choice: Node ↔ Rust

The Node process that runs the SSR pipeline (Express, Fastify, Next-style adapter, whatever) needs to call into `wasmos-ui-ssr` per request. Three options were considered:

- **(a) `wasmtime` CLI subprocess per request.** Spawn `wasmtime run wasmos-ui-ssr-cli.wasm` per render, pass MountRequest JSON on stdin, read HTML+descriptor on stdout. *Rejected.* Fork-per-request cost is O(ms) but engine + component-compile cost is O(hundreds of ms) — amortization to zero requires the process to live across requests. Naive subprocess-per-request throws that amortization away.
- **(b) NAPI addon.** Compile `wasmos-ui-ssr` as a `napi-rs` native module the Node process loads directly. *Right long-term, wrong short-term.* Cross-platform prebuilds (macOS x64/arm64, Linux x64/arm64/musl, Windows x64), CI matrix, symbol-versioning, and the operational risk of native modules crashing the Node process all cost more than Phase-2's shipping timeline can afford. Deferred to Phase-3.
- **(c) WASI-in-Node.** Compile the SSR crate to WASI, run under Node's `--experimental-wasi` or a polyfill. *Rejected outright.* `wasmtime` (which the SSR crate itself uses to instantiate guest components) cannot run inside a WASI environment; this option confuses "component-model guest" with "the wasmtime runtime that hosts one."

- **(d) Long-lived subprocess with framed stdio.** Node spawns `wasmos-ui-ssr` (native binary) once per Node process, exchanges length-prefixed JSON frames over stdio (or a Unix domain socket, or a named pipe on Windows). One process, one engine, one component cache; per-request cost is deserialize + render + serialize. **Accepted.** Ships on any platform Rust builds on, no NAPI toolchain, engine cost amortized across the process lifetime, crash-isolated from Node.

**Default recommendation: (d).** `packages/ssr/` owns the subprocess supervisor (spawn, restart on exit, request routing, timeouts) and exposes a plain async render function. Migration to NAPI (b) is a `packages/ssr/`-internal implementation swap — the render function's shape doesn't change.

#### 5. Vision alignment: "continuity replaces hydration"

`vela-framework.md` line 575 says "Continuity replaces hydration wherever possible" and `vision-elena-wasmos.md` line 311 says server-side rendering is preserved because continuation transfer eliminates hydration as a *reconstruction* process. Reconcile:

**Position: Phase-2 SSR + `hydrate()` is a permanent alternative for the "capsule stays server-side" case, not a temporary bridge waiting for continuity-transfer to obsolete it.**

- Under D-001, the day-one shape is **one capsule per user, hosted on the edge, browser-shell is thin**. The capsule does not migrate into the browser. In that shape there is no "reconstruction" for continuity to replace: the capsule stays where it started, the browser is a projection of it, and hydration means "browser opens a view session against the capsule instance the server-render pass already spun up." That's what D-008's `hydrate()` does. Continuity-transfer doesn't enter the picture because no execution is moving.
- Continuity-transfer (Phase 4 per PLAN.md line 136) becomes the *third* mount shape, alongside `mountView` (fresh session, no server render) and `hydrate` (attach to server-rendered subtree, same instance). It's the answer to "start execution on the edge, migrate it to the browser once the user is interactive." It replaces hydration only for pages where the *capsule side* wants to end up in the browser — a subset of the app graph, not every page.
- For read-heavy pages (marketing surfaces, docs, dashboards that never mutate from the browser), the capsule never needs to move. SSR+hydrate is the honest end state for these pages: server renders, browser observes patches, no wasmtime instantiation on the client for the capsule-side, no continuation descriptor.

The vision-doc phrasing ("wherever possible") is precise: continuity replaces hydration **where execution wants to relocate**. Where execution stays put — the D-001 default for the near-term — hydration in the D-008 sense (attach to an already-live capsule instance from a pre-rendered subtree) is what "preserves server rendering" actually means.

Consequence: D-008's `hydrate()` and Phase-4's continuity-restore are peers, not one obsoleting the other. `resumeView(continuation)` (the Phase-4 primitive already stubbed in `packages/sdk/src/handle.ts:238`) handles execution-relocation; `hydrate(root, descriptor)` handles execution-stays-put. Both compose with D-005 refcounted-idempotent and D-006 instance-identity the same way.

### Closed alternatives

- **Emit no HTML; ship only a descriptor and reconstruct DOM on hydrate.** Rejected. This is "client-side rendering with a marker file" — it defeats SSR's whole point (fast FCP, SEO, JS-disabled fallback readability). The HTML has to be in the document at first paint, before any script runs.
- **Emit HTML with no node-id attribution; hydrator walks HTML and re-runs projection to reconstruct the id table.** Rejected. Requires the browser to run the guest component just to derive node-ids, which reintroduces the wasmtime-instantiation cost hydration exists to avoid. Also fragile: any capsule-side non-determinism between render passes (timestamps, ordering) produces different ids and desyncs the patcher.
- **Hydrator fetches a fresh snapshot from the capsule and diffs against the DOM to derive the id map.** Rejected. The extra round-trip erases the SSR latency win, and diff-derived ids are ambiguous whenever multiple element children of one parent share the same tag+attributes (which is common — think `<li>` lists). Explicit ids in HTML are the only shape that scales.
- **Ship node ids as a separate sidecar JSON file, not embedded in the HTML.** Rejected. A single-artifact HTML fragment is trivially cacheable and CDN-friendly; splitting descriptor and HTML across two responses doubles the coordination work at every layer (fetch ordering, cache invalidation, versioning). Descriptor embeds in the HTML doc via `<script type="application/json" id="wasmos-resume">…</script>`; the same document carries both.
- **NAPI addon as the day-one bridge.** Rejected for Phase-2, kept as the Phase-3 upgrade path (§4).
- **Fully server-owned view session; browser is display-only.** Rejected. That's LiveView / Hotwire — a legitimate architecture, but it means the browser can't take over interactivity locally when the capsule is unreachable, and it forecloses D-001's Phase-2+ "capsule can eventually run browser-side" evolution. `hydrate()` keeps the browser-shell architecture — the browser opens a real ViewConnection, dispatches commands locally, observes patches — it just doesn't pay the mount-time snapshot round-trip.

### Consequences

- **PLAN.md gains an SSR design cite.** §11 "Phase 2–6 skeleton hooks" and §4 "Directory layout" gain a `crates/wasmos-ui-ssr/` + `packages/ssr/` + `examples/task-list/` reference pointing at this decision.
- **`packages/dom-patcher/` gains a `hydrate` entry point.** `DomPatcher.hydrate(root, viewMeta, nodeIdMap, options)` walks the existing subtree, rebuilds `NodeCache` from `data-wnid` attributes + comment markers, seeds versions from `viewMeta`, and returns a patcher that treats the current DOM as the mounted state. `DomPatcher.mount` is unchanged.
- **`@wasmos/sdk` gains `hydrate` / `hydrateIdempotent`.** Shape mirrors `mountView` / `mountViewIdempotent`; wraps the D-008 attach path, delegates DOM adoption to `DomPatcher.hydrate`, wires the returned `ViewConnection` into `sessionByKey` with the same refcount semantics.
- **`@wasmos/protocol` gains ResumeDescriptor types.** TS types + a small runtime validator (`isResumeDescriptor(x)`) live here so both `packages/ssr/` and `packages/sdk/` can import one canonical shape. Wire schema version is `wasmos-ssr/1`.
- **`crates/wasmos-ui-runtime-core` gets extracted.** The engine + linker + resolver + component-cache bootstrap that today lives in `wasmos-ui-runtime` becomes a shared crate so `wasmos-ui-ssr` can reuse it verbatim. Migration is a `git mv` + re-export; the public surface of `wasmos-ui-runtime` is unchanged.
- **Tests that would prove hydration works:**
  1. **`tests/browser/ssr-counter.spec.ts`** — server renders counter to HTML+descriptor; browser loads HTML, calls `hydrate(root, descriptor)`; test asserts (a) no `replaceChildren` was called on `root` (MutationObserver check), (b) initial paint text matches the server's rendered value, (c) clicking increment produces exactly one patch, (d) the version after the click equals `descriptor.view.version + 1`.
  2. **`tests/browser/ssr-idempotent.spec.ts`** — same page but `hydrateIdempotent(key, ...)` called twice back-to-back (StrictMode simulation); asserts one `ViewConnection` is shared, refcount reaches 2, unmounting one leaves the connection alive.
  3. **`tests/browser/ssr-instance-continuity.spec.ts`** — two browser tabs, both hydrate the same SSR response with the same `instanceName`; asserts both see the same live projection (D-006 composition).
  4. **`tests/browser/ssr-version-drift.spec.ts`** — server renders at version N; capsule advances to version N+5 before browser hydrates; asserts the patch stream replays cleanly (fast path) or triggers `resynchronize` (fallback path) without dropping user input.
  5. **`crates/wasmos-ui-ssr/tests/render_shape.rs`** — Rust unit test: given a snapshot, HTML emitter produces output with correct `data-wnid` on every element and correct comment brackets on every text; descriptor's `nodes` list matches document-order walk of the HTML.
- **What breaks if we skip SSR:** cold-page users pay full runtime-guest boot (wasm-cm + component instantiate + snapshot fetch) on FCP — measurably tens to hundreds of milliseconds per initial paint. SEO crawlers see an empty shell. Reader-view and Save-to-Reading-List surfaces see nothing. Devices with no-JS or blocked-JS (corporate proxies, some screen-reader defaults) see nothing. Any of these on its own is a shippable trade-off; together they're the reason SSR is Phase-2 and not Phase-6.
- **First Phase-3 demo wires SSR end-to-end 2026-08-09.** `examples/vela-dashboard/` closes plan-doc [success criterion #2](./vela-phase-3-analytics-dashboard.md#success-criteria) — `curl http://localhost:5312/engineering-metrics` returns HTML with panels' first-frame content visible before any wasm boots. `src/ssr.mjs` is a Node SSR entry that reuses the shipped `demo-data-mock.mjs` `DatasetProvider` to compute per-panel first-frame rows + emits a `<script type="application/json" id="vela-dashboard-ssr">` hydration payload; a Vite `configureServer` middleware calls `renderFullPage()` and injects the SSR subtree into the `#dashboard` mount. Uses the **alternative simpler path** (in-process JS SSR) rather than the `wasmos-ui-ssr-render-cli` subprocess path because the dashboard shell is pure JS (`@vela/dashboard` is a JS runtime; the D-018 visualization IR compiles to JSON, not wasm) — wiring through `wasmos-ui-ssr` would require componentising the shell, a larger lift than the SSR proof needs. When a future landing runs the dashboard inside a WIT-shaped host, the SSR path composes on top of `wasmos-ui-ssr-render-cli` unchanged. Proves the D-008 SSR + hydration story end-to-end for the Phase-3 rewrites: SSR-time snapshot + client hydration replaying live subscriptions from a real provider (duckdb-wasm) is the same shape a wasm-component-hosted dashboard would use, just with a different renderer under the hood.

### Consequences for what's already built

- `packages/sdk/src/handle.ts:238` — `resumeView` stays as the Phase-4 continuation-transfer stub; D-008 adds `hydrate` / `hydrateIdempotent` alongside it. The two are peers per §5.
- `packages/dom-patcher/src/patcher.ts:149` — today's `DomPatcher.mount(root, snapshot, options)` calls `root.replaceChildren(built.root)`. D-008's `DomPatcher.hydrate(root, viewMeta, nodeIdMap, options)` skips the replace and populates NodeCache from existing DOM. Same class; one new static constructor; existing mount path unchanged.
- `packages/dom-patcher/src/lookup.ts:9` — `NodeCache` gains no new API. Reconstruction on hydrate walks the DOM and calls `cache.set(id, node)` for each matched node.
- `crates/wasmos-ui-runtime/src/lib.rs:37` — the `bindings!` macro invocation and the engine/linker/component-cache setup become the substance of the new `wasmos-ui-runtime-core` crate; `wasmos-ui-runtime` and `wasmos-ui-ssr` both depend on it. Public re-exports from `wasmos-ui-runtime` continue to work.

### Follows-from

- **Streaming SSR (`render_stream`) is a follow-up.** The `RenderChunk` shape is reserved in the crate's public API today; the streaming path implements against it once a real large-snapshot use case demands it.
- **NAPI upgrade path (§4 option b) is a separate decision.** Ships as a `packages/ssr-native/` sibling that fronts the same async API; the subprocess path stays as the fallback for platforms where the native module doesn't build.
- **Cross-render capsule warm-pool.** For high-QPS SSR, keeping capsule instances warm across renders (rather than paying capsule-mint cost per page load) is a Phase-3 optimization that composes cleanly with D-006 named instances — `render(instance_name="warmed-42")` reuses the pool. Not blocking Phase-2.
- **`hydrate` + Continuity compose.** A page that first hydrates from SSR and then migrates its capsule into the browser (Phase-4) goes: `hydrate(root, descriptor)` → open ViewConnection → later, `resumeView(continuation)` swaps the underlying transport from "browser talks to server-hosted capsule" to "browser talks to in-browser capsule" without dropping the ViewConnection. `hydrate` establishes the projection; `resumeView` relocates its backing execution. No conflict; the two decisions target different layers.

---

## D-009 — Command cancellation: client-side short-circuit + acknowledged partial-cancel

**Status:** accepted, 2026-08-05
**Affects:** [packages/sdk/src/connection.ts](../packages/sdk/src/connection.ts), [packages/sdk/src/instantiate.ts](../packages/sdk/src/instantiate.ts), [crates/wasmos-ui-runtime/src/session.rs](../crates/wasmos-ui-runtime/src/session.rs), [wit/deps/wasmos-ui/reactive-view.wit](../wit/deps/wasmos-ui/reactive-view.wit)
**Depends on:** [D-003](#d-003), [D-005](#d-005), [D-006](#d-006)

### Decision

`ViewConnection.cancel(idempotencyKey)` is a **client-side short-circuit** paired with a **best-effort wire cancel**. The SDK caller always sees a definite outcome — a synthetic `CommandResult { tag: "rejected", val: { code: "cancelled", ... } }` — within a single microtask of calling `cancel()`. Whether the guest observes the signal, and whether the guest's own execution unwinds, are separate observable facts the caller does **not** wait on.

Concretely:

1. **`ViewConnectionImpl.command()` tracks every in-flight caller** by its `idempotencyKey` in a `Map<string, Set<InflightEntry>>`. Callers that omit `idempotencyKey` get a synthetic tracking id the SDK holds for cleanup — cancel cannot reach those (there's no key to name).
2. **`ViewConnectionImpl.cancel(key)`** looks up the inflight set. If it finds one, it deletes the entry immediately (winning any natural-completion race) and resolves every awaiter with a synthetic `Rejected("cancelled")` whose shape matches the runtime actor's server-side synthesis (see `session.rs::run_session_actor` Cancel arm). It then dispatches the wire-level `cancelCommand` fire-and-forget.
3. **The wire dispatch is best-effort.** Under today's `LiveInstance.callChain` (packages/sdk/src/instantiate.ts:80-88), every `callExport` — including `cancel-command` — serializes through a single promise chain because wasm-cm's cross-instance-nesting guard rejects concurrent entries into the same instance. The cancel therefore queues **behind** the still-executing `command()` and only fires once the guest returns naturally. The local caller has been resolved by then; the wire call is essentially post-hoc bookkeeping.
4. **Multi-race safety** is guaranteed by the delete-before-resolve pattern:
   - **Natural completion wins first** → `consumeInflight()` succeeds; `resolve(natural)`; a later `cancel()` finds no entry and falls through to the wire (returning whatever the guest says).
   - **Cancel wins first** → `cancel()` deletes and resolves synthetically; the natural `.then` handler sees the entry is gone and drops the guest's real result silently (logged at debug).

### The partial-cancel leak we DO ship

**Superseded 2026-08-05** — the "may leak patches" caveat below no longer describes what ships under `awaitGuestCancel: true`. The chain of changes:
- wasm-cm `66c0bdc` (`feat(runtime): pre-empt call class bypasses cross-instance-nesting guard`) added `PreemptClass::for_export_name` and the `try_enter` bypass.
- wasm-cm `695bc6c` (`fix(runtime): PreemptClass classifier walks past WIT dispatch prefixes`) fixed the classifier to strip the interface + `#[method]` + resource prefix so real WIT dispatch names like `wasmos:ui/reactive-view@0.1.0#[method]view-session.cancel-command` classify as `Preempt`.
- wit-js-bindgen `3a817d6` (`chore: rebuild runtime-guest wasm blob from wasm-cm 695bc6c`) refreshed the shipped runtime-guest blob.
- elena-wasm SDK (this repo) landed the `awaitGuestCancel` option + `PreemptClass` export in the earlier commit series.

Callers opting in via `ViewConnection.cancel(key, { awaitGuestCancel: true })` get the strong contract — no patches for the cancelled command arrive after the cancel resolves. The strict browser spec at `tests/browser/cancel-test.spec.ts` (`cancel(key, { awaitGuestCancel: true }) leaks NO patches after resolve`) asserts this and is green. The default `cancel(key)` path retains the short-circuit-first semantics documented below because the fast local resolution is the higher-value default for UI cleanup paths that don't need the strong guarantee.

Patches the guest emits **after** the local short-circuit fires still arrive on the caller's `subscribePatches()` stream. This is by design under the current stack — the SDK cannot abort the wasm callExport that's already inside wasm-cm, and it cannot short-circuit the patches the guest writes on its own continuation. Consumers must treat post-cancel patches as legitimate ones: apply them idempotently, don't assume "no patches leak after cancel" — that stronger contract requires the wasm-cm classifier scoping described below.

The browser cancel spec (`tests/browser/cancel-test.spec.ts`) asserts:
- The `command()` promise resolves as `Rejected("cancelled")` promptly (within 500 ms) of the cancel.
- Post-cancel patches (from the still-executing loop) apply idempotently — SetText on the tick node, no state corruption.
- Version monotonicity is preserved (the DomPatcher's `queuedVersion` gap check still holds).

The spec deliberately does **not** assert:
- That the guest's `cancel_command` was called before the loop finished (scheduling-dependent).
- That zero patches arrive after cancel (partial-cancel leak).
- That the guest's return value is observable (it's dropped through the runtime's `inflight` map when cancelled).

### Why full cancel-with-no-leaked-patches isn't shippable today

The obstacle is the cross-instance-nesting guard in wasm-cm's runtime. Specifically:

- **`crates/wasmcm-runtime/src/reentrancy.rs`** (the `ReentrancyGuard` module) — a runtime-scoped `BTreeSet<InstanceOwner>` protected by `spin::Mutex`, tracking every instance currently on the call-export stack.
- **`crates/wasmcm-runtime/src/reentrancy.rs::ReentrancyGuard::try_enter`** — the gate. If the target owner is already in the set, returns `RuntimeError::ReentryIntoInstance{ kind, .. }` where `kind` is `SameInstance` (set size 1) or `CrossInstanceNesting` (size > 1).
- **`crates/wasmcm-runtime/src/lib.rs::RuntimeInstance::call_export` (~line 14393)** — the sole call site. Every `call_export` acquires an `EntryTicket` for its instance owner via `try_enter`; the RAII drop releases on return.

Result: while `command()` is inside `call_export` for a given instance, no second `call_export` on the SAME instance can proceed. `cancel-command` on the same instance is exactly a second call. The SDK serializes them (through `LiveInstance.callChain`) rather than tripping the guard; either way, cancel can't interrupt an in-flight command.

### The wasm-cm change that would unblock full cancel

Loosen the guard for a designated **pre-empt call class**: any WIT method matching a `cancel-*` prefix (or bearing a future `@preempt` WIT attribute — either shape is defensible; prefix wins on "no WIT extension needed today"). A `cancel-*` call would bypass `try_enter`'s `SameInstance`/`CrossInstanceNesting` rejection, entering the instance while the outer command is still on the stack. The guest's `cancel-command` body would then run — reading a per-key flag, dropping the writer for the target command's patch stream, signaling the runtime to release the outer command's `oneshot` early.

Concretely the change is a two-line addition to `try_enter` (skip the set-contains check for a designated call class) plus a shape at the callsite (`call_export_core` receives a `PreemptClass` enum). The audit changes are proportionally small — `SameInstance`/`CrossInstanceNesting` still fire for non-preempt calls, and a `Preempt` variant in the guard's error surface names the special case in tests.

Once that lands:
- The runtime actor's Cancel arm can await the guest's `cancel-command` **synchronously** and know the guest has stopped writing patches.
- The runtime can drop the writer for the target command's patch stream before releasing the actor's inflight `oneshot`, guaranteeing no post-cancel patches reach the caller.
- The SDK short-circuit becomes redundant for the "no patches leak" contract, though we'd keep it for the local latency win.
- The browser cancel spec's asserted-shape becomes "no post-cancel patches" instead of "patches apply idempotently."

The prefix-vs-attribute pick is: **prefix**. A WIT attribute needs codegen changes in `wit-parser` and every language binding; a naming prefix is enforced at the runtime's call-export dispatch and needs no toolchain work. The prefix is verifiable at boot (`bindings.rs` gains a `preempt_export_names()` list) so a mis-named guest method fails loudly rather than silently getting preempt semantics.

### Closed alternatives

- **Block `cancel()` entirely until wasm-cm ships full cancel.** Rejected. The client-side short-circuit's UX value is real: React StrictMode double-invoke, HMR-triggered unmounts, and route-change aborts all need the caller's `command()` promise to settle promptly. Waiting on the guest — which may be inside a multi-second `writer.write(...).await` loop — freezes the effect cleanup, breaks the retain-after-detach window (D-005), and cascades into unmount hangs. Ship the SDK contract that solves 80% of the problem; document the leak.
- **Expose cancel only as an ambient "detach and reattach" pattern** (drop the ViewConnection, re-mount fresh under the same session key). Rejected. Under D-006 the shared capsule-side instance is addressable by multiple ViewConnections (multi-tab, multi-view). A `detach + reattach` inside one tab leaks the still-running command's effects to every other view on that instance — the guest's patch broadcast fans across the shared `writers` slot, so tab B watches tab A's aborted computation continue emitting. That's a worse contract than the honest partial-cancel we ship: it corrupts the isolation D-006 spent effort establishing.
- **Add a `command().abort()` handle instead of a separate `cancel(key)`.** Rejected. Under D-005 the SDK dedups repeat mounts on a stable key and hands the same `ViewConnection` to every awaiter. `command()`-scoped abort handles imply a per-call cancellation token, which means every framework adapter needs to plumb the token through — React's `useEffect` cleanup, Vue's `onScopeDispose`, Svelte's `onDestroy`, Elena's `disconnected`. A key-addressable `cancel(idempotencyKey)` composes with the primitives every adapter already has for de-dup (the idempotency key is the D-005 handle-identity anchor); no new plumbing.
- **Have the SDK poison LiveInstance.callChain directly** — clear the promise slot when cancel wins, unblocking anything queued behind. Rejected. `callChain` exists specifically to serialize `callExport` against wasm-cm's re-entry guard; clearing it mid-flight would cause the guard to reject the next queued `callExport` (it's still holding `EntryTicket` for the outer command). Correct handling requires the wasm-cm change; the SDK cannot fix this from userland.

### Consequences

- **`ViewConnection.cancel()`'s return value changes semantics.** Was: "did the guest observe and unwind" (Rust runtime's `CancelOutcome::Cancelled { guest_observed: true }`). Now: "did the SDK's local short-circuit match an inflight awaiter". False falls through to the wire and returns whatever the guest says. The interface docstring in `packages/sdk/src/connection.ts` was updated in the same commit to reflect this; consumers relying on the old boolean semantic will see `true` more often than before (any inflight match now returns true, regardless of guest cooperation).
- **The SDK-side `inflight` map is a `Map<string, Set<InflightEntry>>`, not a `Map<string, InflightEntry>`.** Callers who supply the same `idempotencyKey` for two concurrent `command()` calls (a non-idiomatic pattern the runtime dedups on the wire) get both awaiters tracked separately; `cancel(key)` fans the synthetic Rejected across every entry in the set. Simpler `Map<string, Entry>` would have overwritten the first entry with the second and stranded the first caller's promise forever.
- **We do NOT clear the `LiveInstance.callChain` slot early on cancel.** The wasm callExport for the in-flight command is already inside wasm-cm; the JS side cannot abort it. The chain advances naturally when the guest returns; the SDK's short-circuit only resolves the caller's outer promise. This is important to the correctness argument: any attempt to clear the chain slot would let a second `callExport` race the still-running command and trip wasm-cm's guard.
- **The runtime actor's Cancel arm (`crates/wasmos-ui-runtime/src/session.rs`) is unchanged.** Its `inflight` map and synthetic `Rejected("cancelled")` shape are the model the SDK short-circuit copies. Both sides producing the same synthetic result means a caller talking to a remote capsule via the actor sees the same outcome shape as one going through the client-side short-circuit — no divergence to reconcile at Phase-3 remote-transport time.
- **The browser cancel spec (`tests/browser/cancel-test.spec.ts`) documents the semantics** rather than asserting the unshippable stronger contract. Bringing full cancel online is a spec update, not a spec rewrite — the assertions that hold today (prompt short-circuit, idempotent patch application) still hold after the wasm-cm change; the "may arrive after cancel" language just becomes "must not arrive after cancel."
- **The cancel-test guest (`crates/wasmos-cancel-test-component/`) is deliberately advisory.** Its `cancel_command` records the key but the loop MAY or MAY NOT observe it in time. This matches the runtime's contract — a cooperating guest can honour the signal, but the SDK doesn't require it to — and keeps the test's contract legible to reviewers.

### Consequences for what's already built

- `packages/sdk/src/connection.ts:73-273` (`ViewConnectionImpl.command` + `ViewConnectionImpl.cancel`) — the short-circuit lives here. `InflightEntry` is a private interface; `inflight` and `consumeInflight` are private members. The `ViewConnection.cancel` interface docstring was rewritten to match the new semantics.
- `packages/sdk/src/instantiate.ts:80-88` — `LiveInstance.callChain`'s comment already explains the guard; D-009 adds the "cancel can't jump the queue" observation. No code change here.
- `crates/wasmos-ui-runtime/src/session.rs:415-464` — the actor's Cancel arm is the model the SDK short-circuit mirrors. Unchanged; its inflight map continues to handle the "cancel wins first" race server-side for callers who go through the runtime path (SSR, tests).
- `wit/deps/wasmos-ui/reactive-view.wit:429-460` — the `cancel-command` WIT method's doc-comment (line 444: "the runtime resolves the caller's pending `command()` future with `command-result::rejected { code = \"cancelled\" }`") accurately describes both the runtime's and the SDK's synthesis. No WIT change needed.
- `crates/wasmos-ui-runtime/tests/wire.rs:113-174` — the runtime's wire tests exercise the actor-side cancel path directly. They stay as-is; the SDK short-circuit is orthogonal.

### Follows-from

- **Full-cancel is shipped 2026-08-05.** wasm-cm `66c0bdc` + `695bc6c` + wit-js-bindgen `3a817d6` + the elena-wasm SDK's `awaitGuestCancel` option compose the end-to-end no-leak path. Under `cancel(key, { awaitGuestCancel: true })` the wire cancel-command fires via the preempt bypass, the runtime actor's Cancel arm drops the target command's patch writer before the SDK's local promise resolves, and the strict browser spec (`tests/browser/cancel-test.spec.ts` — `cancel(key, { awaitGuestCancel: true }) leaks NO patches after resolve`) is green. Default `cancel(key)` remains the short-circuit for the fast-cleanup case.
- **Wire-level cancel could ship AbortController semantics.** `session.command(cmd, { signal: abort.signal })` maps to `cancel(cmd.idempotencyKey)` on abort. Purely additive; the underlying wire is unchanged. Not blocking the D-009 landing.
- **Adapter guidance is a `packages/react/README.md` note** (and Vue/Svelte/Elena siblings): "effect cleanup should call `session.cancel(key)` to bound the pending-command latency, but MUST tolerate late-arriving patches through the projection." Not a decision; just documentation of the D-009 contract in the place adapter authors will hit it.
- **A wasm-cm PR wiring the pre-empt call class would obsolete this decision's leak clause but not this decision.** D-009's SDK-side short-circuit stays as the fast path; the wasm-cm change turns the "may leak patches" caveat into "guaranteed no leak" without touching the SDK's contract shape. Landed as of 2026-08-05: wasm-cm `66c0bdc` + `695bc6c` + wit-js-bindgen `3a817d6`. Both paths (short-circuit default, awaited-guest strong contract) ship in the same commit series.

---

## D-010 — Cross-world composition for Vela components: bridge world + shared substrate trait

**Status:** accepted, 2026-08-05
**Affects:** [vela-strategy.md](./vela-strategy.md), [vela-framework.md](./vela-framework.md), [continuity-demo.md](./continuity-demo.md), [vision-elena-wasmos.md](./vision-elena-wasmos.md)
**Depends on:** [D-002](#d-002), [D-006](#d-006), [D-008](#d-008)

### Problem

The Phase-3 `form-workspace` showcase (see [`examples/form-workspace/README.md`](../examples/form-workspace/README.md)) had to cut the substrate story: it ships a hand-rolled JSON envelope because a Vela component that exports `wasmos:ui/reactive-view` cannot also participate in `wasm-continuity`'s freeze/restore story without a scaffold neither project had shipped. The vision-doc promise — "applications resume execution rather than reconstruct it" — needs one guest that speaks BOTH surfaces: the reactive-view protocol the browser drives, AND a `ContinuityEnvelope`-shaped surface the capsule (or a `cross_process_freeze` peer) drives.

Concretely: today's `wasmos-form-workspace-component` writes a JSON blob keyed by `sessionStorage["…session-id"]` into IndexedDB. There's no `blake3` integrity digest, no `WorkloadId`, no `Generation` counter, no interoperability with `wasm-continuity-example-counter-wasm`'s freeze output. To fix that, the guest needs to expose a freeze/restore export that produces bytes byte-identical to what `wasm-continuity`'s own `Substrate::begin_freeze` produces — AND it still needs to serve reactive-view mounts, snapshots, patch streams, and commands.

### Decision

**One component exports both worlds via a bridge world; a shared Rust trait — `VelaComponentState` — is the seam that keeps reactive-view state and continuity state coherent.**

Three pieces:

1. **A dedicated freeze/restore WIT interface — `wasmos:continuity/freeze-restore@0.1.0`.** Lives under `wit/deps/wasmos-continuity/`. Four exports: `freeze() → list<u8>`, `restore(list<u8>) → result<_, string>`, `workload-id() → string`, `generation() → u64`. Bytes on the wire are canonical JSON encodings of `wasm-continuity::envelope::ContinuityEnvelope` with a blake3 integrity digest — byte-identical to what `wasm-continuity-example-counter-wasm::freeze` produces given the same logical state, so a browser tab can freeze through this surface and a native `cross_process_restore` can pick the bytes up.

2. **A bridge world — `elena-wasm:worlds/browser-ui-continuity`.** Lives at `wit/browser-ui-continuity.wit`, declares `export wasmos:ui/reactive-view@0.1.0` AND `export wasmos:continuity/freeze-restore@0.1.0`. One component targets it, one `wit_bindgen::generate!` call produces both `Guest` traits. Existing `browser-ui` world (reactive-view only) stays as-is.

3. **A shared substrate crate — `wasmos-vela-substrate`.** Provides:
   - The `VelaComponentState` trait (state is `Serialize + Deserialize`, carries a `WorkloadId` + `Generation`, has a `component_identity()` hook).
   - `freeze(state) → Vec<u8>` and `restore(&mut state, bytes)` helpers that seal / verify a `ContinuityEnvelope` around the state.
   - The invariant proof: a unit test that mutates a `Counter`-shaped state, freezes, deserialises, and asserts the destination state matches the source.

### The invariant

> **The bytes the browser observes via reactive-view AND the bytes an envelope carries out of `freeze()` are two projections of one canonical state, refreshed at the same instant, with no divergence window in between.**

Spelled out: every `command()` that mutates state on the reactive-view side goes through the same `&mut S: VelaComponentState` reference the freeze/restore path reads. When the guest's command handler returns:

- The reactive-view side has already broadcast a `PatchSet` whose `to_version` equals the new logical version.
- The next call to `freeze()` sees exactly that state (not a snapshot from before the mutation, not a snapshot that has since drifted).
- The next call to `restore(bytes)` replaces `*state` in place, and — because the state IS the reactive-view's source of truth — the next `snapshot()` (or the patch broadcast that follows via a `resynchronize`-shaped emission) reflects the restored fields. Reactive-view subscribers do NOT see a stale view of pre-restore state.

The mechanism: the guest holds ONE `Rc<RefCell<S>>` (single-threaded wasm32); the reactive-view session's `command()` handler and the freeze-restore interface's `freeze()`/`restore()` both borrow it. Sync borrows serialise trivially. There is no other place where state can live. Any impl that adds a shadow copy (e.g. a "cached last-frozen state" alongside the live state) is a bug that breaks this invariant.

### Closed alternatives

- **Option A — two separate components composed at deploy time via `wac`.** Rejected. `wac` (WebAssembly Compositions, present at `/Users/zacharywhitley/.cargo/bin/wac` 0.10.1) *could* fuse two components into one at deploy time, but composition would need a shared-memory or shared-state channel between them — and Wasm components don't share memory. Any state coordination would have to travel through an intermediate WIT interface passing bytes back and forth, which loses the "one canonical state" invariant this decision is built around. Also multiplies the artefact count from one `.wasm` per Vela component to two, breaking the D-002 "component is one deployable unit" premise.

- **Option C — reuse `wasm-continuity`'s `wasm-continuity:form-recovery/form` world directly.** Rejected. The form-recovery WIT is form-specific (`set-title`, `set-body`, `priority` enum) — it's an example workload, not a substrate surface. Coupling a Vela substrate to that WIT would ship the example's opinions (a title field, a body field) into every Vela component that wants freeze/restore. `wasmos:continuity/freeze-restore` is the generic peer — the same envelope wire format, but no form-specific vocabulary.

- **Option D — status quo (hand-rolled JSON envelope in the app layer).** Rejected. This is what `form-workspace` ships today; the corner-cuts section of its README pins it as debt. No integrity check (a nefarious tab-local script that rewrites the envelope-DOM node between command and freeze is undetected). No `WorkloadId` (two tabs with the same `sessionStorage` id look identical to any observer; a real workload identity carries across freeze/restore boundaries and audit logs). No `Generation` counter (nothing distinguishes a stale envelope from a fresh one on ambiguous restore). No wire-format compatibility with `wasm-continuity`'s own tooling (a browser freeze cannot be replayed by `cross_process_restore` — the two speak different envelopes).

- **Option B (chosen) — bridge world + shared substrate trait.** See above. wit-bindgen 0.60 already supports multi-interface worlds (the `wasmos-datatable-component` uses this pattern for `wasmos:data-table/data-table` + `wasmos:ui/reactive-view`); this decision adopts the same shape and gives the pattern a formal substrate for the continuity leg.

### Backwards compat

Existing components that export only `wasmos:ui/reactive-view` — `wasmos-task-list-component`, `wasmos-terminal-component`, `wasmos-datatable-component`, `wasmos-ui-test-components` — target the `browser-ui` world and stay untouched. The new `browser-ui-continuity` world is strictly additive: an opt-in target for components that want the freeze/restore leg. A component that doesn't want it doesn't pay the wasm-continuity dep cost.

### Consequences for what's already built

- **`wasmos-form-workspace-component`** — migrates from `browser-ui` (reactive-view only) to `browser-ui-continuity` (both). The hand-rolled JSON envelope in `serialize_envelope` / `parse_envelope` is retired in favour of `wasmos_vela_substrate::freeze` / `::restore`. The envelope DOM node (`form-workspace:envelope`) now displays a summary of the `ContinuityEnvelope` (workload_id + generation + integrity prefix) — the raw canonical JSON is available via the new WIT `freeze()` export, not scraped from the DOM. Playwright spec's freeze/restore round-trip continues to pass because its assertions are field-based, not envelope-format-based.
- **`wasmos-task-list-component`** — migrated 2026-08-06. The `Rc<RefCell<TaskListState>>` (tasks + next_id + workload_id + generation) rides the substrate; the guest targets `browser-ui-continuity` and exports both surfaces. SSR + hydrate is unaffected — the ResumeDescriptor shape is snapshot-derived and the substrate does not touch `snapshot()`'s output. Second-consumer confirmation: the pattern generalises to add/toggle/remove workload shapes without new substrate API. The invariant proof for this shape lives alongside the Counter one in `wasmos-vela-substrate`'s test module (`invariant_freeze_restore_roundtrip_task_list`), so a future substrate change that breaks the task-list-shaped workload fires at `cargo test -p wasmos-vela-substrate` before the browser spec runs.
- **`wasmos-terminal-component`, `wasmos-datatable-component`, `wasmos-ui-test-components`** — no changes. They export `browser-ui` only.
- **`examples/form-workspace/`** — the browser side keeps its IndexedDB envelope round-trip, but now calls `freeze()` / `restore()` on the guest for the bytes (rather than reading a DOM node's textContent). The wire is real: freeze bytes carry a blake3 digest verified on restore, and the workload_id is a stable `WorkloadId` (`Uuid`), not a `sessionStorage` UUID pretending to be one.
- **`examples/task-list/`** — no changes required. The example uses `@wasmos/sdk`'s `hydrate()` which reads a `ResumeDescriptor` from the SSR'd document; that path is oblivious to the freeze-restore export. The task-list guest can freeze/restore via its new WIT surface if a future example wants to demonstrate cold-restart, but the SSR-golden-path browser spec (`tests/browser/task-list-ssr.spec.ts`) touches only the reactive-view surface and continues to pass.

### Follows-from

- **`wasm-continuity` needs no changes on its side.** The elena-wasm `wasmos-vela-substrate` crate depends on `wasm-continuity` (path dep, sibling checkout) for `ContinuityEnvelope`, `EnvelopeBody`, `Integrity`, `WorkloadId`, `Generation`, `LogicalState`, `LogicalEncoding`, and `ComponentIdentity` — all already exported. No new API on the wasm-continuity side; the substrate crate uses the existing seam.
- **`wac` remains the right tool for multi-component composition at deploy time** — this decision doesn't preclude it. When Vela grows a use-case that genuinely needs two independent components with independent lifecycles bolted together (e.g. a UI component that reuses a general-purpose auth capsule via linking, not just importing), `wac` is what does the fusing. This decision is specifically about the case where ONE component owns BOTH surfaces of one workload.
- **Substrate surface will grow.** `freeze-restore` today is four exports; a Phase-4 lane may add `checkpoint`, `pending-effects`, or capability-requirement introspection. Additive, gated behind version bumps of the interface package.
- **SSR + continuity compose.** A component that exports `browser-ui-continuity` can be SSR'd exactly as `browser-ui` components are: SSR only reads `snapshot()`, and the substrate trait doesn't change the snapshot shape. Continuity-restore inside an SSR round-trip is the "restore first, then render the restored snapshot" ordering; nothing in D-008 has to move.
- **Multi-tab coordination stays out of scope.** Two tabs with the same instance-name still see one shared state via D-006. Freeze in one tab, restore in another → the shared state is replaced under both. That's what D-006 already promises; this decision doesn't relax it.

---

## D-011 — Formal adoption of the Vela Styling IR

**Status:** accepted, 2026-08-05
**Affects:** [vela-styling-ir.md](./vela-styling-ir.md), [vela-framework.md](./vela-framework.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)
**Depends on:** [D-002](#d-002), [D-004](#d-004), [D-007](#d-007), [D-008](#d-008)

### Decision

Vela adopts the **Styling Intermediate Representation** described in [`docs/vela-styling-ir.md`](./vela-styling-ir.md) as the framework's visual layer. Landing this decision is the Phase 0 gate on the design proposal — from here forward the IR is the target every downstream Vela component, every third-party adapter, and every alternative renderer compiles against. The design doc's Non-goals and Implementer directives are load-bearing and travel with this decision.

The core commitments this decision ratifies:

- **Intent, not implementation.** Every IR statement names what a thing is (`role: action.primary`, `state: focus-visible`); values live in themes. No hex codes, no pixels, no CSS keywords in the IR core. Consumers writing raw CSS are unaffected — the IR compiles *to* CSS and is not a CSS replacement.
- **Tokens and rules are separate layers.** Tokens are the theme's values (`accent = #2563eb`, `radius.control = 6px`). The IR is rules and relationships (`primary actions use accent surfaces`). Themes never reference components, roles, or states; the IR never carries values. One theme drives every Vela component, every adapter, every backend.
- **Five backends; CSS is Phase 1.** CSS + Shadow DOM ships first. SSR (Phase 3), terminal / native / PDF (Phase 4) are peer targets — not exports of the CSS backend. Terminal precedes native because it's the harder pressure test on the abstraction (per the design doc's Implementer directive 5).
- **The component contract is the visual ABI.** Each component declares its `parts` in WIT (`list-parts`), and the compiler validates that every part named in a style rule maps onto a declared part. This is the same contract shape D-002 gave the functional side of a component; the styling IR extends the "components ship one deployable unit" premise to visual identity.
- **Adapter fit tiers apply.** D-007's clean / contested / shim taxonomy is the audit that decides whether a third-party library gets a styling adapter and what shape it takes. Shoelace = clean (Shadow DOM parts already exposed); Material = partial (some parts exposed); HTMX = shim (no parts, attribute-selector reach). The tier belongs in the adapter's `README.md`, same as it does today for framework adapters.

Two supporting docs land alongside this decision: [`docs/styling-ir/roles.md`](./styling-ir/roles.md) (the seed role catalog with owner, intent, reference value, and contrast target per role), and [`docs/styling-ir/paper-compile.md`](./styling-ir/paper-compile.md) (the walked-through compile of `<vela-button>` against the seed light theme + resolver — the design doc's stated acceptance gate for landing this decision as accepted). A grammar spec skeleton lives at [`docs/styling-ir/grammar.md`](./styling-ir/grammar.md).

### Closed alternatives

- **Ship raw CSS in Vela components.** Rejected. The whole point of the Vela substrate under [D-002](#d-002) is that a component is a portable unit. Shipping CSS pins visual identity to the web platform, kills every non-web backend the design doc calls for (terminal, native toolkit, PDF, SSR-safe hydrate), and — most importantly — kills styling interop. A `<vela-button>` styled by raw CSS is the same interop problem the design doc's opening section names: another Shoelace, another Material, another vocabulary that doesn't align with any of the others. The IR exists precisely because that path forecloses the ecosystem.
- **Adopt Shoelace's tokens as the canonical set.** Rejected. Shoelace is a well-designed system, but adopting its `--sl-*` vocabulary as the substrate would lock Vela to one design system's assumptions (Shoelace ships opinions on radius scale, spacing steps, color-role names) at exactly the layer that has to stay neutral. Adapters like `@vela/shoelace` map Shoelace's parts *onto* the IR — the inverse relationship. Elevating Shoelace's vocabulary to canonical would demote every other design system to "second-class adapter of Shoelace," which is a strictly worse ecosystem shape than "every design system is a peer adapter of a neutral IR."
- **Leave styling to userland.** Rejected. This is the design-system-fragmentation status quo the design doc opens by naming: every framework has a component ABI (custom elements + Shadow DOM + slots + attributes), none have a styling ABI, and the result is that a Shoelace button, a Spectrum dialog, and a FAST menu on the same page look like three different apps. Userland styling means Vela contributes nothing to interop — components ship with hand-rolled CSS, themes don't port, cross-platform renderers stay impossible. The whole reason to invest in the IR is that the design-system-fragmentation status quo is exactly what we're not shipping.

### Consequences

- **No code lands as part of this decision.** Phase 0 is scope + spec + one paper compile. The role catalog, grammar spec, and paper compile ship as separate commits alongside this decision (each a doc-only commit). The MVP is Phase 1's `<vela-button>` + light theme + `examples/form-workspace` migration — that's the first code delivery under the IR.
- **The role catalog is a living document.** [`docs/styling-ir/roles.md`](./styling-ir/roles.md) starts as a seed; adding a role is a doc-PR against the catalog, not a compiler change. Roles carry `owner`, `intent`, `reference-light-value`, and `contrast-target-role` metadata so a designer can evaluate a proposed role without wasm-cm knowledge. The `owner` field is a placeholder ("designer TBD") for every seed role — this is a seed set, not a governance commitment. First designer sign-off on the seed is a Phase 1 landing gate, per the design doc's closing note.
- **The grammar spec lives separately.** [`docs/styling-ir/grammar.md`](./styling-ir/grammar.md) is the surface a Phase 1 parser author reads. Detail level: enough to identify terminal boundaries; not a complete grammar. Ambiguities are marked `TBD` rather than papered over — the parser gets to resolve them with the design doc's Non-goals in hand.
- **The design doc's Appendix now points at the catalog file.** The seed catalog section in `docs/vela-styling-ir.md` is refactored to link into `docs/styling-ir/roles.md` rather than duplicate the list. Single source of truth for the role catalog is the roles-doc; the design doc names the categories and defers to it.
- **Adapter fit tiers span both surfaces.** D-007 already sorts framework adapters (React, Vue, Svelte, Elena, Angular = Tier 1; Datastar-class contested = Tier 2 not shipped; HTMX = Tier 3 shim). The styling IR reuses that vocabulary for design-system adapters: Shoelace = clean styling fit (Shadow DOM parts exposed); Material = partial (some parts exposed, some not); HTMX = shim styling fit (attribute-selector reach only). An adapter's styling tier is documented in its own `README.md` alongside its framework tier when both apply.
- **The design doc's directives become invariants under this decision.** Notably: (1) do not ship the full role catalog before Phase 1 lands, (2) never bundle adapter code with the core, (3) hydrate-safe SSR output is non-negotiable in Phase 3, (4) terminal backend before native backend, (5) no screenshot pixel-diffs in adapter tests. Reviewers on Phase 1+ PRs check against this list.
- **Cross-repo impact is minimal.** wasm-cm and wasm-continuity are untouched. wit-js-bindgen consumes the styling-IR component contract (the `parts` + `role-hint` shape from the design doc's Component-contract section) via the existing WIT-to-Rust path — no new generator. Package layout changes (the `crates/wasmos-styling-ir/` + `packages/@wasmos/styling*` tree the design doc sketches) land as part of Phase 1, not this decision.
- **The design doc's open questions stay open.** Recommendations in the design doc's Open Questions section are non-binding on this decision — Phase 1 gets to revisit them with running code in hand. The one recommendation this decision does affirm as the going-in position: WIT for the component-parts contract, custom declarative syntax for the styling rules (two files per style bundle). Deviations from that require a follow-up decision, not a Phase 1 PR comment.

### Consequences for what's already built

- **No packages change.** Every existing Vela component (`wasmos-form-workspace-component`, `wasmos-task-list-component`, `wasmos-terminal-component`, `wasmos-datatable-component`, `wasmos-ui-test-components`, `wasmos-cancel-test-component`) keeps its hand-rolled DOM. The IR compiles against a component's declared parts, and no existing component declares `parts` yet. Phase 1's first migration is `examples/form-workspace` (per the design doc's First-consumer section); the rest migrate opportunistically after the pipeline is proven.
- **`packages/dom-patcher` is unaffected.** The IR compiles to CSS the browser applies; the patcher is orthogonal — it moves nodes and mutates properties, the CSS backend renders them. The `data-vela-state` attribute vocabulary the design doc introduces is a new attribute set the patcher will see and forward, but it needs no patcher change to do so.
- **The [D-008](#d-008) SSR pipeline gains an IR-shaped consumer in Phase 3.** The SSR crate emits `data-wnid` today; Phase 3 adds `data-vela-state` alongside it (both are IR-managed attributes; both must be stable across render → hydrate). Nothing in D-008 has to move; the styling-IR SSR backend is a new emitter that composes with the existing `RenderedView` shape.

### Follows-from

- **[`docs/styling-ir/paper-compile.md`](./styling-ir/paper-compile.md) is the acceptance artefact.** The design doc's closing paragraph names two Phase 0 gates: (a) at least one dry-run compile of an existing example against a paper theme + resolver, and (b) sign-off on the role catalog seed set from at least one designer. Gate (a) ships as part of this decision (a paper compile of `<vela-button>` against the seed light theme + resolver, with dark-theme / high-contrast / reduced-motion variants walked through). Gate (b) is a Phase 1 landing prerequisite — this decision does not gate on it, but Phase 1's MVP PR does.
- **Phase 1 ships `<vela-button>` under the IR** *(shipped 2026-08-05)*. First code delivery: `crates/wasmos-styling-ir/` (parser + compiler + validation), `packages/@wasmos/styling/` (JS runtime + backend selection + theme loading), `packages/@wasmos/styling-css/` (CSS + Shadow DOM backend), `packages/@vela/theme-light/` + `@vela/theme-dark/` + `@vela/theme-high-contrast/` (three reference themes; the last is CI-required), `packages/@vela/components-core/` (first `<vela-button>` component with primary / secondary / quiet / destructive variants). Acceptance: `examples/form-workspace` migrated to `<vela-button>` end-to-end (`refactor(form-workspace)` commit); runtime theme swap covered by `tests/browser/form-workspace-theme-swap.spec.ts` (colour change verified; element identity survives; form-field value survives); pixel-diff visual coverage landed in `tests/browser/form-workspace-styling.spec.ts` against committed baselines under `tests/browser/screenshots/` for both the light theme and the runtime-swapped dark theme (Playwright's snapshot infrastructure wired at the same time — `snapshotPathTemplate` + `toHaveScreenshot` defaults in `tests/browser/playwright.config.ts`, PNGs marked binary in `.gitattributes`). Non-goals for Phase 1 held: the full role catalog wasn't shipped (bake against a small vocabulary first, per the design doc's Implementer directive 1); alternative backends weren't shipped; the SSR emitter wasn't shipped. See [`docs/vela-styling-ir.md#phase-1-delivery-notes`](./vela-styling-ir.md#phase-1-delivery-notes) for the commit-by-commit landing narrative.
- **Grammar-spec completions travel with the parser.** [`docs/styling-ir/grammar.md`](./styling-ir/grammar.md) starts as a skeleton; Phase 1's parser fills in the `TBD` marks as the implementation resolves each ambiguity. The doc is authoritative for the surface; the parser must not diverge from it silently.
- **Third-party adapter shape audit is required before any `@vela/<library>/` package lands.** Same audit shape as D-007's framework audit: (1) does the library's DOM expose named parts the IR can reach? (2) does the library resist runtime theme swaps? Answers determine the tier (clean / partial / shim); the tier determines whether an adapter ships and what shape it takes. Adapter READMEs document the tier alongside D-011's link.
- **Contrast and accessibility validation ship in the compiler.** The design doc names contrast + focus-ring checks as Phase 1 deliverables; the seed role catalog's `contrast-target-role` field is the input this validation reads. Every role that carries `contrast-target-role` gets a compile-time check that its reference-light-value hits AA against the target role's reference-light-value. Failures block the compile.
- **Chart-palette roles landed 2026-08-08.** Five new roles under a new "Chart palette" category — `chart.categorical`, `chart.sequential`, `chart.diverging`, `chart.axis-line`, `chart.grid` — added via the "How to add a role" process this decision established. Consumer of record: D-018's Phase-1 `<vela-chart>` renderer, wired to resolve mark fills + axis strokes from these roles when a theme is bound and fall back to a hard-coded D3 default palette when nothing is bound (D-011's "renders as unstyled semantic HTML without a theme" invariant preserved). Seed catalog grows from 44 to 49 roles across 10 categories; the Rust IR mirror at `crates/wasmos-styling-ir/src/roles.rs` gains a `ChartPalette` `RoleFamily` variant. See [`docs/styling-ir/roles.md`](./styling-ir/roles.md#chart-palette) for the WCAG rationale — the high-contrast theme meets AAA large-graphical 4.5:1 on axis + grid, verified in `crates/wasmos-styling-ir/src/contrast.rs`.

---

## D-012 — `callChain` contention model for multiplexed capsule hosts

**Status:** accepted, 2026-08-05
**Affects:** [packages/sdk/src/instantiate.ts](../packages/sdk/src/instantiate.ts), [packages/sdk/src/transport.ts](../packages/sdk/src/transport.ts), [PLAN.md](../PLAN.md) §14.1
**Depends on:** [D-005](#d-005), [D-006](#d-006), [D-009](#d-009)

### Problem

`LiveInstance.callChain` (packages/sdk/src/instantiate.ts) is a single promise chain that serialises every `callExport` on one wasm instance. It was introduced to close the React StrictMode double-invoke race (D-005) against wasm-cm's cross-instance-nesting guard (see D-009 §"Why full cancel-with-no-leaked-patches isn't shippable today"). Under a single-tab in-page transport this is right-sized — one caller at a time.

PLAN.md §14.1 changes the shape: a SharedWorker capsule host runs ONE runtime-guest instance per `(origin, componentIdent)` and serves N tabs. Every tab's `command()` funnels through the same `callChain`. A slow command on tab A now stalls a command on tab B, on tab C, and any other view attached to the same capsule-side instance. This is worse than the observable status quo — the SSE-bridged multi-tab today has independent per-tab capsules and independent callChains — so shipping the SharedWorker host on top of the current `callChain` shape without rethinking it would introduce a genuine regression, not just move contention around.

### Classification of the operations that route through `callChain`

Enumerating what actually calls `LiveInstance.callTopLevel` / `callMethod` today (grep across packages/sdk):

1. **`ViewSession.command(cmd)`** — the hot path. Runs `wasmos:ui/reactive-view@0.1.0#[method]view-session.command`. Semantically per-view: a `UiCommand` is scoped to a `view-id`, and the runtime actor (crates/wasmos-ui-runtime/src/session.rs) is a per-view Girder actor that already serialises its own inbox. On a multi-tab host, two tabs' commands against different views on the same instance are truly independent.
2. **`ViewSession.snapshot()` / `subscribePatches()` / `metadata()` / `resynchronize()`** — read-side, per-view. Same argument: per-view actor inbox already serialises; the SDK's `callChain` adds nothing beyond what the runtime actor gives us.
3. **`mount(mount-request)` (top-level, not per-view)** — the D-005/D-006 mount path. Must serialise against a concurrent mount for the same `(logical-name, scope)` because the runtime's instance registry is what does the "first attach creates, subsequent attaches return the same instance" enforcement. Wire-level serialisation is a belt-and-braces layer on top of the runtime's atomic registry op, but under the SharedWorker host the registry is on the runtime side of the wire — the SDK doesn't own the invariant any more.
4. **`ViewSession.cancel-command(key)`** — D-009 pre-empt bypass. Already routes AROUND `callChain` via `dispatchPreempt` (byte-prefix `cancel-` classifier, mirroring wasm-cm 66c0bdc). Non-blocking today; stays non-blocking.
5. **`ViewSession.detach()` and resource-drop** — per-view teardown. Per-view actor semantics as above.

The invariant `callChain` was defending is wasm-cm's cross-instance-nesting guard (`crates/wasmcm-runtime/src/reentrancy.rs::ReentrancyGuard::try_enter`, referenced in D-009): while `call_export` for an instance owner is on the stack, no second `call_export` on the same owner can proceed. Two things sharpen this:

- The guard is scoped to the **instance owner**, not the runtime. Two instances co-located inside one runtime-guest do NOT contend on each other's ticket.
- The guard fires only for **synchronous re-entry** — the second `call_export` must land while the first is still on the wasm stack. In JSPI mode the first call's `promising` boundary suspends into JS and the guest's wasm frame is off the stack while the JS-side await is pending. A second `call_export` on the same instance during that suspension window trips the guard the same way a synchronous nested call would, because the runtime treats the outstanding ticket as still held (D-009's D-009 §"Why full cancel-with-no-leaked-patches isn't shippable today" is the definitive reference here). This is the whole reason the SDK-side `callChain` exists — it's the userland enforcement of "at most one outstanding call_export per owner".

### D-009 pre-empt-class effect on the answer

D-009's pre-empt bypass is scoped to a WIT-name prefix (`cancel-`). Under wasm-cm 66c0bdc's `PreemptClass::for_export_name`, only cancel-classified calls skip both the runtime's `try_enter` check AND (mirrored) the SDK's `serialize()` route. Regular commands stay under the guard. Extending pre-empt classification to ordinary commands is out of scope for this decision — it's a wasm-cm change (D-009's leak clause maps exactly), and the pre-empt semantics ("interleave with an in-flight outer call") are wrong for ordinary commands that expect the runtime actor's inbox ordering to be preserved.

Concrete implication: under the SharedWorker host, `cancel(key, { awaitGuestCancel: true })` still bypasses whatever queueing we build; ordinary `command()` still queues.

### Decision

**Keep the per-instance serialisation invariant. Move the queue to a per-`(instance, view)` granularity where the semantics permit, and put the queueing infrastructure host-side so N tabs multiplex through ONE per-instance queue rather than N independent queues.**

Concretely, the SharedWorker capsule host maintains:

1. **Per-instance dispatch queue** — one `Promise<unknown>` chain per `LiveInstance`, exactly the shape `callChain` has today. This is the wasm-cm-guard-driven invariant and cannot be relaxed without a wasm-cm change. Every export dispatch (ordinary; cancel-classified bypasses) awaits its instance's tail before entering `call_export`.
2. **Per-view command inbox** — an ordered async queue per `view-id`, keyed on the view handle the host tracks alongside the tab's port. `command()` from a tab enqueues to the view's inbox; a per-view drain worker pulls one at a time and awaits the per-instance queue only when it dispatches. Two tabs commanding two different views on the same instance still contend at the instance queue, but their per-view inbox ordering (which is what the runtime actor's inbox mirrors) is preserved regardless of scheduling.
3. **Reads bypass the command inbox** — `snapshot()`, `metadata()`, `resynchronize()`, `subscribePatches()` are read-side and do not need per-view command ordering. They enter the per-instance queue directly. This is safe because the per-view actor on the runtime side is what serialises reads-vs-writes against its own state; the SDK's queue only defends the wasm-cm guard, which is oblivious to op semantics.
4. **Pre-empt-classified calls skip both queues** — the D-009 fast path. `cancel-*` prefix mints a `dispatchPreempt`-shaped call at the host; the host does NOT enqueue it on either queue and dispatches immediately. Symmetric with the in-page transport's `dispatchPreempt` route.

The queue lives host-side (inside the SharedWorker). Tabs send `{ op: "command", view, cmd }` over their `MessagePort`; the host owns the queue. This is the load-bearing bit: N tabs × N queues (today's in-page shape replicated per tab) would make the tabs' locks disjoint but let the wasm-cm guard fire when two tabs' calls collide inside the runtime — the host must own the serialisation because the host owns the runtime.

### Closed alternatives

- **A. Keep `LiveInstance.callChain` unchanged, put a per-tab queue in front of it.** Rejected. Tabs' queues are disjoint, so nothing prevents tab A's `callChain.then(op)` from resolving between tab B's `getTail` and `then(op)`. The wasm-cm guard fires; the SDK reports a `ReentryIntoInstance` error to a caller that did nothing wrong. The bug is race-condition-shaped: fine under load, breaks under contention.
- **B. Wait for a wasm-cm change that scopes the re-entrancy guard per-view or per-caller.** Rejected as a blocker. The guard is a correctness invariant for wasm-cm — the underlying wasm engine cannot re-enter a suspended `call_export` for the same instance without corrupting the instance's canonical-ABI state (borrow tables, canonical-lift/lower buffers, cross-component nesting counters). A per-view scope would require the runtime to know about view identity, which is a `wasmos:ui`-specific concept the wasm-cm layer intentionally doesn't see. The proper level for view-aware queueing is the SDK / capsule host, not wasm-cm.
- **C. Drop the queue entirely; let wasm-cm's guard error propagate to the caller.** Rejected. Callers cannot recover — the natural response is "retry after a short delay", which is exactly what `callChain` implements more efficiently. Handing the failure to userland pushes complexity into every framework adapter and yields no simplification (adapters would each re-invent `callChain` at a worse layer). Wasm-cm's error is a correctness backstop, not a userland surface.
- **D. Move the queue OUT of the SharedWorker and into each tab's SDK.** Rejected for the same reason as (A): disjoint queues cannot enforce the invariant across tabs. A distributed lock protocol between tabs would work but adds round-trips to every dispatch — the SharedWorker is already the shared coordinator we need; putting the queue there is free.

### Consequences

- **`LiveInstance.callChain` is unchanged for the in-page transport.** The chain stays as it is, and the in-page transport's semantics stay byte-for-byte identical. This decision only shapes what the SharedWorker host does; existing consumers of `InPageTransport` are unaffected.
- **`SharedWorkerTransport`'s host owns the queue.** The tab-side transport reduces to a thin MessagePort marshaller: `openSession` → `{ op: "open-session", req }` → response with a session handle; `command` → `{ op: "command", view, cmd }` → wait for `{ result }`. All queueing happens on the host between receiving the message and calling into the underlying `LiveInstance`.
- **The wire is JS structured clone over `MessagePort`.** `UiCommand` payloads carry BigInts in `LeafValue::Integer`; structured clone handles them natively (unlike `JSON.stringify`, which is why the SSE relay needed the `$bigint` shim — see PLAN.md §14.1). No serialisation shim required.
- **Per-view inbox observability is a diagnostic surface.** The host exposes `{ op: "diag/queue-depth", view }` → `{ inflight, pending }` behind a debug flag so tools like `@vela/dev` can spot a slow command that has queued 10 more behind it. Not wired to `@wasmos/sdk/dev` in the first landing — the diagnostic slot is documented for the follow-up.
- **The invariant is verifiable in tests.** A stress spec fires N concurrent `command()`s from M tabs and asserts none produce a `ReentryIntoInstance` wire error. The spec is small (mount → parallel dispatch → observe) and lives in `tests/browser/counter-multi-tab.spec.ts` when the SharedWorker host lands.
- **D-009's `awaitGuestCancel` composes.** The pre-empt-classified `cancel-command` still bypasses the host's queue by the same classifier the SDK uses. The strict "no leaked patches" contract is unchanged: fire the wire cancel via the preempt path, await, then resolve the local awaiter.
- **The retain-after-detach window (D-005) still lives on `WasmOSHandleImpl`.** Session cache is a browser-shell concern per D-005/D-006 split; each tab keeps its own `sessionByKey` cache. Two tabs opening the same idempotent key each get a per-tab `ViewConnection` wrapper; both wrappers eventually reach the same capsule-side view because the host's `openSession` deduplicates on `(componentIdent, instanceName)`. The retain-after-detach timing is per-tab; the host's per-view record survives until the LAST tab detaches.
- **Multi-view fan-out on one instance is now genuinely one thread of execution.** Under the in-page transport today, two views on one instance already serialise through the same `callChain`. Under the SharedWorker host, that's true for two views regardless of which tab they live in. This is the whole point of the D-006 shared-instance clause — behavioural parity between "one view, one tab" and "one view, many tabs" and "many views, many tabs" — and per-view inbox + per-instance queue is what delivers it.

### Consequences for what's already built

- **No change to `packages/sdk/src/instantiate.ts`.** `callChain`, `serialize`, `dispatchPreempt`, `route`, and the D-009 classifier all stay as-is. Adding a comment noting the D-012 decision is fine but not load-bearing.
- **`packages/sdk/src/transport.ts` gains the `SharedWorkerTransport` implementation in the follow-up commit.** The transport interface (`openSession`, `listInstances`, `dumpTrace`, `shutdown`) is unchanged; the queue shape is an internal choice of the implementation, invisible to callers.
- **`packages/sdk/src/cross-tab.ts` (the SSE bridge helper) retires with the follow-up.** Its file header names D-006's cross-tab clause; D-012 confirms the retirement is the right shape (the queue moves into the SharedWorker; the bridge is no longer needed). Any current consumer becomes a build error at the retire commit — the whole point of the migration is that the bridge is redundant under the shared host.
- **The `counter-multi-tab` example's `vite.config.mjs` sheds `crossTabRelay()` at migration time.** The Vite dev server keeps `serveWasm`; the SSE relay middleware and `/_wasmos/cross-tab-stats` diagnostic go away. The Playwright spec at `tests/browser/counter-multi-tab.spec.ts` upgrades to genuine identity assertions (one capsule, two tabs, shared state without any replay indirection) rather than the current lockstep-via-replay assertions.

### Follows-from

- **Ordinary-command pre-empt classification is a wasm-cm follow-up if we ever need it.** Today's per-view inbox + per-instance queue is enough because per-view actor semantics already give us ordering guarantees. A future wasm-cm change to scope the re-entrancy guard per-view (or add a `@reentrant-safe` WIT attribute) would let us drop the SDK-side queue entirely for tagged calls, but that's a wasm-cm-side rework at least the size of the D-009 pre-empt-class landing.
- **A capsule host that runs multiple instances in one runtime-guest naturally splits the queue.** Today's in-page transport caches one `LiveInstance` per `componentIdent`; two components see two instances see two chains. The SharedWorker host inherits this: one queue per `LiveInstance`, so two components on the same host don't cross-contend. This falls out of the design and doesn't need extra work; documenting it here because reviewers ask.
- **Pipeline analysis stays an optimisation, not a correctness argument.** The design does not attempt to pipeline reads with writes even where semantics permit — the added scheduling complexity is not worth the marginal throughput win before we have measured evidence a real workload contends. If the diagnostic surface shows a queue depth problem in practice, that's the trigger for the pipelining follow-up.

### Cross-engine reality (2026-08-06)

The initial D-012 landing verified Gate 1 (`WebAssembly.promising` + `WebAssembly.Suspending` functional inside `SharedWorker` global scope) on Playwright-bundled Chromium only. `tests/browser/playwright.config.ts` `projects` was `[chromium]`; the callChain contention model assumed Chromium-shape JSPI. This section pins the observed reality on the two other engines Playwright ships, empirically probed against `examples/jspi-sw-probe/` and `examples/counter-multi-tab/`. Facts as of `Playwright 1.62.1` / `firefox v1538` / `webkit v2336` on darwin arm64.

| Engine  | Version               | `WebAssembly.Suspending` + `.promising` in SW scope | `jspi: true` boot | Suspending `list-instances` round-trip | Counter multi-tab shared-state semantics |
| ------- | --------------------- | --------------------------------------------------- | ----------------- | -------------------------------------- | ---------------------------------------- |
| chromium | 141.0 (playwright v1234) | present | ok | `list`, `items: 0` | pass (2 tabs share one instance; primary-close survives) |
| firefox  | 153.0 (playwright v1538) | present | ok | `list`, `items: 0` | pass (2 tabs share one instance; primary-close survives) |
| webkit   | 626.1.1 / Safari-shipped WebKit 26.5 (playwright v2336) | present | ok | `list`, `items: 0` | pass (2 tabs share one instance; primary-close survives) |

Concrete facts this table asserts:

- **All three engines ship JSPI in SharedWorker global scope.** Both `WebAssembly.Suspending` and `WebAssembly.promising` are exposed AND functional when invoked from `SharedWorker` global scope — not just the page's main thread. The 2025-era caveat "Firefox is behind `javascript.options.wasm_js_promise_integration`" and "WebKit has not shipped JSPI" no longer applies to the browsers Playwright currently bundles. Firefox 153 has the flag flipped on by default; the WebKit build Playwright bundles from `webkit-2336` (mid-2026) ships JSPI unconditionally.
- **The wasm-cm `promising`-of-`call_export` + `Suspending`-of-`dispatch-host-callback` chain the runtime-guest uses works on every engine.** The probe boots the runtime-guest with `jspi: true` (which is `bootRuntimeGuest`'s "wrap `dispatch-host-callback` in `WebAssembly.Suspending` and `call_export` in `WebAssembly.promising`" path) and dispatches a suspending export end-to-end. The `list-instances` export decodes to `list<string>` on every engine.
- **The SharedWorker capsule host's cross-tab shared-state semantics hold on every engine.** `tests/browser/counter-multi-tab.spec.ts`'s two clauses — (a) two tabs on the same SharedWorker share ONE instance and see each other's increments without a relay, (b) the SharedWorker + instance survive primary-tab close, and a THIRD tab opened later attaches to the SAME instance already carrying the pre-close count — pass identically on chromium, firefox, and webkit. D-006's cross-tab clause is structural, not engine-conditional.
- **The `callChain` contention model does not need per-engine specialisation.** Because the `promising`+`Suspending` shape and the per-instance re-entrancy guard the SDK enforces around it are engine-agnostic (wasm-cm's cross-instance-nesting invariant is a WebAssembly-runtime invariant, not a browser API detail), the per-`LiveInstance` dispatch queue described above lands unchanged on every engine.
- **Sync fallback stays load-bearing regardless.** The `installSharedWorkerHost` code path still selects the sync boot when `jspiAvailable()` returns false (`WebAssembly.Suspending` or `WebAssembly.promising` missing on `self` inside the SharedWorker global). The probe spec explicitly asserts the fallback boot works even on engines where JSPI does work, and the multi-tab spec's SharedWorker survival test does not depend on JSPI. If a later engine build ships a broken `Suspending` (constructors present, boot throws — the `jspi-blocked-sync-fallback-ok` probe verdict) or removes them entirely (`jspi-unavailable-sync-fallback-ok`), the capsule host degrades to sync mode without a code change and the multi-tab semantics still hold.
- **The one thing that DID need engine-conditional configuration is Playwright's own project matrix.** `tests/browser/playwright.config.ts` `projects` now lists `chromium`, `firefox`, and `webkit`; the two specs above are the only members of the browser matrix that run on the non-chromium projects today (other specs depend on chromium-specific screenshot baselines and other chromium-only setup). Extending the rest of the matrix to firefox/webkit is out of scope for this cross-engine verification pass; the SharedWorker/JSPI-shape specs were the ones D-012 cared about.
- **Environmental hurdles installing/running the browsers.** Playwright's `firefox` and `webkit` browsers install cleanly on darwin arm64 (`playwright install firefox webkit`, cached under `~/Library/Caches/ms-playwright/{firefox-1538,webkit-2336}`; ~500 MB each). No launch flags or per-project `use.launchOptions` overrides are required — the defaults produced by `devices["Desktop Firefox"]` / `devices["Desktop Safari"]` work.

---

## D-013 — Mount-time capability check: enriched grant + runtime enforcement

**Status:** accepted, 2026-08-05
**Affects:** [PLAN.md](../PLAN.md) §14.2, `crates/wasmos-ui-runtime-core/src/capability.rs`, `crates/wasmos-ui-runtime/src/{runtime.rs,session.rs}`, `crates/wasmos-ui-ssr/src/runtime.rs`
**Depends on:** [D-006](#d-006), [D-008](#d-008)

### Decision

The Phase-3 mount-time capability check is a **two-party contract** between a pluggable `CapabilityChecker` and the runtime's own enforcement layer. The checker inspects the full `MountRequest` and issues a structured `CapabilityGrant`; the runtime re-inspects the grant's fields at mount and at every subsequent authorised operation. Neither party's decision suffices on its own.

- **The checker sees the full mount request** — component ident, projection, parameters, continuation descriptor, instance-name — and returns either a `CapabilityGrant` or a structured `DenialReason`. Denial reasons are an enum (`Expired`, `ProjectionOutOfScope`, `AudienceMismatch`, `UnknownParameter`, `InvalidParameterValue`, `ContinuationVerificationFailed`, `Other`) so audit sinks and the SDK can pattern-match instead of parsing strings.
- **`CapabilityGrant` carries `id`, `audience`, `expires_at`, and `projection_scope`.** Empty `projection_scope` means "all projections allowed"; a `None` expiry means "never expires". Every field is `Arc`-wrapped or a copy type — cloning is cheap so the grant travels with every audit event and lives in the session record for the whole session.
- **The runtime is the sole enforcement authority for the grant's fields.** After `check_mount` returns, `UiRuntime::mount` and `SsrRuntime::render` re-check `is_expired()` and `allows_projection(&req.projection)`. Each violation surfaces as `ViewError::AuthorityDenied(reason.to_string())` — the WIT variant already exists (no WIT change).
- **Expiry is checked at every command dispatch, not only at mount.** The session actor tests `grant.is_expired()` on every `CommandRequest::Command / Snapshot / Resynchronize` and refuses with `code = "authority-expired"`. Cancel and Detach are unconditional — a caller must be able to reclaim a stuck session regardless of authority state.

Sample checker `ParameterSchemaChecker` ships alongside `AllowAll`: it validates parameter keys against an allow-list (with an optional per-key validator), gates continuation descriptors against a caller-provided list, and stamps every issued grant with the configured audience / expiry / projection scope. Not intended as production policy; it exists so downstream code and tests have a something-that-actually-refuses.

### Consequences

- **`AllowAll` remains the default.** Every existing example and every browser test opts into it. Enrichment is strictly additive — nothing needs to be re-wired to keep working.
- **`DenialReason` becoming an enum breaks any code that pattern-matched on the old tuple-struct form.** Only the runtime and SSR crates did so (`denial.0`); both are updated to `denial.to_string()`. No public consumer relies on the old shape.
- **The WIT `view-error` variant does NOT change.** `authority-denied(string)` already carries the wrapped denial. Structured denial lives host-side; the wire stays stable. If a future SDK needs the enum tag on the wire, the follow-up decision extends the variant rather than reusing this one.
- **The checker is not called mid-session.** Once a grant is issued the runtime enforces its own copy — the checker is offline as far as ongoing dispatch is concerned. ~~A revocation channel (checker notifies the runtime to expire a grant early) is deferred; today an operator sets a tight `expires_at` at mount if they need short-lived authority.~~ **Revocation channel shipped 2026-08-08** as `RevocationChannel` / `RevocationSignal` / `RevocationReason` / `SessionId` in `wasmos-ui-runtime-core` — see the follows-from clause below for the shape and `crates/wasmos-ui-runtime-core/src/revocation.rs` for the implementation. **In-process cross-node transport scaffolding shipped 2026-08-08** (the `RevocationTransport` trait + `InProcessRevocationTransport` reference impl + `UiRuntimeBuilder::with_revocation_transport` wire-in point); a real network-backed broadcast overlay remains cross-repo (Phase-5+ WasmOS-side).
- **Composes with [D-006](#d-006).** The checker's parameter/continuation gates run BEFORE `instance-name` resolution; the capsule's `(instance-name, scope)` authority runs on top. The checker cannot see the capsule's instance registry — it works from the mount request alone — which keeps the two authorities on non-overlapping concerns.
- **Composes with [D-008](#d-008).** `SsrRuntime::render` runs the same check-then-enforce pipeline as `UiRuntime::mount`. Warm-pool entries are keyed by `(component, instance)` — the grant is not part of the key, so a second render must pass its own capability check (grants don't leak across renders).

### What the checker can inspect

- `req.component` — the ident string the caller wants to load.
- `req.projection` — the projection name the ident should expose.
- `req.parameters` — the flat `list<view-parameter>` of `{name, value}` string pairs (WIT limits them to strings deliberately).
- `req.continuation` — the opaque descriptor, or `None` for a fresh mount. The checker is where Phase-4's signed Continuity descriptors get verified.
- `req.instance_name` — the D-006 logical name, or `None` for an anonymous instance.

Deliberately absent (checker inputs the runtime does not surface today):
- **Caller identity.** No `caller_id` / auth-token parameter. A production checker that needs one requires an SDK-side surface change — likely a new field on `MountRequest`, likely gated behind D-006's follows-from bullet on instance-registry-inspection getting a diagnostic capability. Adding it here without the SDK change is out-of-scope for this decision.
- **Guest-side state.** The checker runs before the wasm component is compiled — it cannot ask the capsule anything.

### What the checker can reject

Any subset of the following. Denial paths that don't fit a specific variant use `DenialReason::Other(String)`, but new recurring shapes should get their own variant rather than reusing `Other`.

- Parameter keys not in the schema → `UnknownParameter`.
- Parameter values that fail a validator → `InvalidParameterValue`.
- Continuation descriptors the checker cannot verify → `ContinuationVerificationFailed`.
- Audience the caller cannot prove → `AudienceMismatch` (a Phase-3 checker that inspects an auth token).
- Anything expressible as a shorter, structured message via a future variant.

### What the runtime enforces on top

- `grant.is_expired()` at mount and at every command / snapshot / resynchronize dispatch → `Expired`. Refusing at mount catches checkers that mint an already-past grant; refusing mid-session catches grants that expire while the session is live.
- `grant.allows_projection(&req.projection)` at mount → `ProjectionOutOfScope`. A grant scoped to `["counter"]` refuses `terminal` even if the checker itself didn't say so.

### Audit surface on denial

- `runtime.mount()` refusals surface as `RuntimeError::View(ViewError::AuthorityDenied(reason.to_string()))`. Callers pattern-match on the variant; the string is human-readable and starts with `capability denied: <specific reason>`.
- Mid-session command refusals additionally fire an `AuditEvent::CommandRejected { code: reason.tag(), ... }` so audit sinks see the structured tag (e.g. `"expired"`) alongside the command name. `code` on the wire (in `CommandResult::Rejected`) uses the human-facing string `"authority-expired"` to distinguish it from a guest-side rejection.
- Refusals at mount time do NOT fire a `ViewMounted` event — nothing was mounted. A production audit sink that wants to record refused mounts subscribes to `RuntimeError` at the caller boundary; a mount-refused event on the sink is a follow-up decision.

### Closed alternatives

- **Denial reason as a bare `String`.** Rejected. The runtime and SDK both want to filter on the shape (denial for a bad parameter is an authoring bug in the mount request; denial for an expired token is a re-login prompt); string-matching regressed twice during Phase-2 spikes before the enum landed.
- **Checker returns a `grant + view-error`** (wire types) directly. Rejected. Mixes the mount-time gate with the wire surface; a checker returning a `view-error::patch-gap` is nonsensical. The two-type split (`DenialReason` host-side, `ViewError::AuthorityDenied` wire-side) keeps the checker's contract narrow.
- **Grant enforcement done inside the checker.** Rejected. A checker that also does its own enforcement would rerun `is_expired()` at every dispatch, which requires threading the checker into the session actor. The current split lets the checker be effectively stateless — issue the grant, walk away — and the runtime own the ongoing enforcement.
- **Extend the WIT `view-error` variant with a structured `denied` arm.** Rejected for this decision. `authority-denied(string)` already round-trips the denial reason via its `Display` impl; wire consumers today don't need the tag. When a Phase-4 SDK path grows a reason it needs to branch on, that's the moment to extend the WIT — and it becomes a follow-up decision, not a bonus feature bundled here.

### Follows-from

- **Caller identity is an SDK-side surface change.** A production checker that binds grants to a caller ID needs a new field on `MountRequest` (or a sibling method). That belongs in D-006's follows-from clause on capsule-side authority, not this decision. Attempting to bolt it on here would ship a checker input nothing on the caller side populates.
- ~~**Revocation channel is deferred.** Today short-lived grants approximate revocation via tight `expires_at`. A `RevocationSignal` broadcast (checker → session actor) becomes worth building when a real capsule has a revoke button; the shape is likely a `tokio::sync::watch` the actor can pop into its `select!`, alongside the existing `fault_notify`.~~ **Revocation channel shipped 2026-08-08.** The public shape lives in `crates/wasmos-ui-runtime-core/src/revocation.rs` and matches the sketch: a `tokio::sync::watch` broadcast, one channel per `UiRuntime`, every session actor subscribes and races the subscriber in the same `select!` as the existing `fault_notify` and inbound command channel. The published enum is `RevocationSignal::{Idle, Revoked { session_id, reason, at, origin }}`; `Idle` is the initial value a fresh subscriber sees (actors must not tear down on `Idle`); `origin: Option<NodeId>` was added 2026-08-08 alongside the cross-node transport scaffolding (see below). `RevocationReason` is structured — `CheckerRequested / OperatorRequested / PrincipalRevoked / PolicyChanged / Other(String)` — so audit sinks bucket by a stable `tag()` string rather than parsing free-form text. `SessionId` is a newtype (`Arc<str>` under the hood) so the revoke surface can't accept any old string. The publish call is `RevocationChannel::revoke(session_id, reason)`; a runtime-level convenience wrapper is `UiRuntime::revoke_grant(session_id, reason)` — the name distinguishes this grant-side revocation from D-015's principal-side `RuntimeAuth::revoke_session`. Tear-down drains the actor's inflight map into a synthetic `CommandResult::Rejected { code: "authority-revoked" }`, audits `RevocationExecuted { view_id, reason_tag, reason, at }`, then runs the existing detach path with `DetachReason::Revoked`. Repeated revocations of the same `SessionId` are idempotent — the audit event fires exactly once per actor. Non-goals kept out of the original landing: cross-node revocation (a Phase-5+ story that composes on top via a WasmOS-side broadcast overlay), synchronous "await tear-down" semantics (`revoke_and_await()` is a follow-up when a consumer needs it), and any change to the WIT wire surface (the wire's `command-result::rejected(code, message)` variant round-trips the new code string unchanged).

    **Cross-node revocation transport scaffolding shipped 2026-08-08 (in-process reference impl only).** The trait `wasmos_ui_runtime_core::transport::RevocationTransport` — `publish(signal)` OUT to peers, `subscribe_inbound(channel)` for the peer→local relay, `local_node_id() -> NodeId` for loop-detection — lives in `crates/wasmos-ui-runtime-core/src/transport.rs` alongside the reference implementation `InProcessRevocationTransport::pair()` (two `tokio::mpsc`-backed transports wired back-to-back, for tests and as a template). Loop-detection rides on the new `RevocationSignal::Revoked::origin` field: `None` for locally-minted publications, `Some(peer_node_id)` for peer-relayed ones; the runtime's `revoke_grant` path only invokes `transport.publish` on locally-originated signals, so a peer that echoes a signal cannot start a two-node loop. Wire-in is opt-in via `UiRuntimeBuilder::with_revocation_transport(Arc<dyn RevocationTransport>)`; no transport is installed by default and the single-process behaviour is preserved verbatim. Publish failure is fire-and-forget — the local bus fires first and the transport publish is spawned onto tokio afterwards, so a network partition CANNOT block local revocation semantics; the transport's `TransportError` is logged and recorded to the audit sink as a synthetic `ResourceReleaseFailed`. Deliberately NOT shipped in this landing (still cross-repo / Phase-5+): any real network-backed transport (Zenoh pub/sub, gRPC stream, Redis channel); a policy for message ordering or delivery guarantees beyond "at-most-once, best-effort" (the trait's contract is the seam, not a delivery guarantee); a WIT wire change (the wire is unchanged). The WasmOS-side broadcast overlay that implements the trait for real remains cross-repo.
- **Structured audit for refused mounts.** A `MountRefused { component, projection, denial_tag }` audit event pairs naturally with the runtime's mount-refusal path. Not shipped in this decision because no existing consumer would notice the absence; add it when a sink actually consumes structured mount-refusal counts.
- **Signed Continuity descriptors.** Phase 4 wires `wasmos-continuity`'s descriptor verifier into a real checker. The variant it produces on failure is `ContinuationVerificationFailed`; the shape landed with this decision so Phase 4's plumbing has a place to land without churning the enum.

---

## D-014 — Progressive reactivity: HTML-first, capability-not-jurisdiction

**Status:** accepted, 2026-08-06
**Affects:** [vela-progressive-reactivity.md](./vela-progressive-reactivity.md), [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)
**Depends on:** [D-002](#d-002), [D-004](#d-004), [D-007](#d-007), [D-008](#d-008), [D-011](#d-011)

### Decision

Vela ships reactivity as **incremental, local, and optional** infrastructure. The primary authoring surface is ordinary HTML. Adopting one reactive relationship (e.g. `vela.derive("output[name=total]", ["input[name=quantity]", "input[name=price]"], ...)`) MUST NOT force the surrounding page to become a "Vela application." The full architectural outline lives at [vela-progressive-reactivity.md](./vela-progressive-reactivity.md); this decision binds implementation to its constraints.

Concretely, seven properties bind any code Vela ships:

1. **HTML remains primary.** Authored structure is recognizable HTML, not a template language.
2. **Reactivity describes dependencies, not runtime.** `vela.derive` and peers state "when X changes, recompute Y" without requiring components, hooks, stores, effects, or providers.
3. **Cost scales with the feature.** One reactive field ≈ one reactive field's worth of runtime — not an SPA's worth.
4. **Reactive boundaries are explicit.** A `vela.derive` call binds a specific DOM subtree; the rest of the document stays ordinary HTML.
5. **SSR is not a separate architecture.** Server-rendered pages acquire behavior when Vela runs; the initial HTML is not a throwaway shell.
6. **Removing Vela degrades, doesn't destroy.** Underlying `<form>`, `<a>`, `<output>` still work.
7. **Adoption is reversible.** One Vela feature does not force every future UI decision into Vela. Coexists with web components, plain JS, React, Vue, Svelte, and server-rendered fragments.

### Closed alternatives

- **"Vela is a framework; adopt it or don't."** Rejected. That's the exact discontinuity D-014 exists to close — the false binary between static HTML and full-SPA. Every existing framework's philosophy already occupies that stance; Vela's differentiation is the middle.
- **"Progressive reactivity replaces D-002/D-004."** Rejected. The full-component tier remains correct for durable/complex state (WIT wire, capsule split, `Projection<T>`, D-010 substrate). Progressive reactivity is a peer lane BELOW that, not above. Both coexist in the same document.
- **"Fold progressive reactivity into `@wasmos/sdk`."** Rejected. The SDK is the async-first surface for capsule-backed sessions (D-003); it's the WRONG entry point for "one derived total on a form." Progressive reactivity's runtime is a separate, smaller module a page can load without booting the SDK. Concretely: `@vela/reactive` (or equivalent — package name a Phase-1 decision) with no dependency on `@wasmos/sdk`, `@wasmos/protocol`, or `@wasmos/codec`.

### Consequences

- **Vela has a documented tier ladder now.** From lowest to highest: ordinary HTML → `vela.derive` on selectors → custom elements with local reactive scopes → full Vela components (D-002 shape) → WasmOS-backed applications with continuity. Adopting a higher tier does not deprecate lower tiers. Documented in [vela-progressive-reactivity.md §"Positioning against the rest of the Vela stack"](./vela-progressive-reactivity.md#positioning-against-the-rest-of-the-vela-stack).
- **`vela.derive` is the primitive to design first.** The Phase-1 landing PR ships `vela.derive`, one small demo, and a Playwright spec proving the "one line of Vela on a static form" story. No components, no capsules, no sessions. ~~Deferred: reactive-region annotations (`<vela-reactive>`), computed selectors, cross-document sync, event delegation as reactive input.~~ **All four shipped 2026-08-08 (Phase-2) — see `Follows-from` below and PLAN.md §14.4.A Phase-2 checkpoint.**
- **Existing decisions stay correct.** D-002/D-004/D-006/D-008/D-010/D-011 all continue to describe their tier. D-014 documents the peer tier below them.
- **No new adapter tier.** D-007's Tier-1/2/3 taxonomy for `@wasmos/<framework>` adapters is a different axis (framework-to-SDK bridging). Progressive reactivity is BELOW the SDK entirely — it doesn't need a per-framework adapter because it doesn't compete with framework primitives; it composes with them.
- **The Styling IR still applies.** D-011's roles and themes work on any DOM Vela touches, whether progressive-reactivity-enhanced or full-component. `<vela-button>` and a `vela.derive`-enhanced `<button>` both resolve through the same theme tokens.
- **Phase-3 chat rewrite exercises cross-doc + `eventCell` end-to-end 2026-08-08.** The third Phase-3 rewrite (see [`docs/vela-phase-3-chat.md`](./vela-phase-3-chat.md)) is the first in-application composition of the D-014 Phase-2 extensions — cross-document sync (BroadcastChannel-fanned dataset writes) AND delegated event inputs (`@vela/reactive/event-input`'s `eventCell` driving the typing-indicator's debounced upsert) — at higher per-second write density than either sibling Phase-3 rewrite. The demo's typing sidebar subscribes to the `typing` table; the compose textarea's `input` events feed a `eventCell("#compose", "input")`; a subscriber debounces (~600ms) and upserts `{ user_id, channel_id, last_typed_at }` through `@wasmos/dataset`; the upsert delta fans through the same `wasmos-chat-sync` BroadcastChannel every other write goes through and re-inserts on peer tabs. Sidebar dot updates on presence heartbeat (5s cadence) exercise the same shape. Nothing new landed with this — the Phase-2 primitives shipped 2026-08-08 as feature commits on `@vela/reactive`; this is the first in-application consumer that fans both extensions through one production-shaped composition.
- **Auth ↔ reactive bridge — framework-neutral wrapper shipped, framework adapters still downstream.** `@wasmos/auth`'s `subscribe()` handle is a change-notifier; wrapping it in a reactive cell so a `derive` can bind against the current principal is a small helper that a page hand-rolled in the PLAN's §14.4 Phase-1 landing. **Framework-neutral bridge shipped 2026-08-08 as `@vela/auth-reactive`** — `principalCell(runtime)` / `claimCell(runtime, uri)` / `roleCell(runtime)` return read-only `ReadonlyCell<T>` handles with ref-counted `runtime.subscribe` sharing (N readers pay for one auth listener). Framework-specific adapters (React `useSyncExternalStore`, Vue `ref`, Svelte `writable`, Angular `signal`) still belong DOWNSTREAM — each is a two-line wrapper over `@vela/auth-reactive` and stays outside the primitive runtime so a page consuming this bridge doesn't inherit a framework dependency. See `packages/auth-reactive/README.md` + PLAN.md §14.4.A Phase-3 checkpoint.

### Consequences for what's already built

- The Vela docs' "you are here" ladder needs to be visible from every doc's landing section. This decision commits to adding a one-line "Tier X — [what this doc covers]" chip near the top of [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), and the applicable adapter READMEs. Small; a follow-up PR.
- The design-doc [vela-progressive-reactivity.md](./vela-progressive-reactivity.md) is the load-bearing spec for the constraints above. Any implementation PR that adds a reactive primitive names D-014 and the constraint it satisfies in the PR body.
- No existing code changes as part of THIS decision. Deferring the actual `vela.derive` primitive to its own landing PR keeps the decision itself scoped to the architectural commitment.

### Follows-from

- **Phase-1 delivery: `@vela/reactive` package with `vela.derive` + `vela.effect` + `vela.compute` (scoping confirmed 2026-08-06).** Roadmap entry to be added to PLAN.md alongside the Styling IR Phase-3 scope in §14.3. The MVP ships the full basic triad: `vela.derive` for pure derived values, `vela.effect` for authored side effects (DOM mutations, network calls, WasmOS capability invocations), and `vela.compute` for dependency-graph-based computations. Selector-target + selector-dependencies + one `<script>` tag to load remains the loading surface. Bundle-size target loosens from ≤10 KB gzipped to **≤25 KB gzipped** to accommodate the three-primitive scope; the "cost scales with the feature" constraint still applies (loading `@vela/reactive` for one `derive` call still pays only for the primitives the page actually uses via tree-shaking).
- **Documentation onboarding.** README.md gains a "Two entry points" section: "Progressive reactivity for a static page" (D-014) and "Full Vela component" (D-002). Currently the README pitches only the higher tier; D-014 formalizes that the lower tier is a first-class entry point.
- ~~**A future decision could formalize the tier ladder as a standing contract.** If reactive-region annotations, computed selectors, or event-delegation-as-reactive-input reach the design stage, they land as their own decisions cross-referencing D-014's constraints rather than as sub-clauses of this one.~~ **Phase-2 shipped 2026-08-08** without a new decision — the four deferred extensions fit inside D-014's existing constraints (HTML remains primary, cost scales with the feature, reactive boundaries explicit) and land as feature commits on `@vela/reactive` rather than as their own top-level decisions. Details in PLAN.md §14.4.A Phase-2 checkpoint. Any FURTHER escalation (multi-user coordination, server-driven reactivity, framework-adapter surface) still remains a candidate for a distinct decision.

---

## D-015 — Authentication, authorization, and capability model as first-class Vela architecture

**Status:** accepted, 2026-08-06
**Affects:** [vela-auth.md](./vela-auth.md), [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)
**Depends on:** [D-002](#d-002), [D-006](#d-006), [D-013](#d-013), [D-014](#d-014)

### Decision

Vela ships **authentication and authorization as part of the application model, routing model, state model, and deployment environment** — not as middleware every application assembles independently. The five concerns (authentication, authorization, delegation, audit, revocation) are distinguished explicitly; identity is a runtime service exposed via a WIT interface; authority is capability-shaped explicit data; policy is declarative; enforcement occurs at every protected boundary. The full architectural outline lives at [vela-auth.md](./vela-auth.md); this decision binds implementation to its constraints.

Concretely, seven properties bind any code Vela ships in the auth surface:

1. **Identity is a host service.** A WIT `identity` interface with `authenticate` / `current-principal` / `refresh` / `logout`. Applications depend on the contract, not on any provider (Auth0, Okta, Cognito, Keycloak, etc.).
2. **`principal` is more general than "user".** Human user, service, device, application, workload, delegated agent — one type covers them all.
3. **Authorization is declarative at the protected boundary.** `require capability(resource)` decorates routes, component actions, state subscriptions, and data queries — the runtime enforces uniformly regardless of the request origin. Hiding a button in the browser is not authorization.
4. **Capabilities are the native model, not roles.** Roles compile into capabilities. A capability carries subject/resource/operation/scope/expiration/delegation-constraints/issuer/audience/revocation-id/provenance. Composes with [D-013](#d-013)'s existing `CapabilityGrant`.
5. **Enforcement crosses four boundaries.** Route, component, state, data. State subscriptions and data queries are authorized independently — a user MUST NOT be able to subscribe to unauthorized data merely because the UI hides it.
6. **Server-side and client-side policy share one source.** Policy is defined once and compiled into representations for server enforcement, Wasm component enforcement, client presentation, static analysis, docs, and tests. The browser may present based on policy; the authoritative decision remains at the protected boundary.
7. **Secure defaults, opt-out not opt-in.** HttpOnly/Secure cookies, SameSite defaults, CSRF, PKCE, strict redirect validation, session rotation, short-lived access authority, refresh-token isolation, audience validation, no tokens in browser storage, constant-time comparisons, rate-limiting hooks, audit logging, explicit trust-proxy config.

### Closed alternatives

- **"Auth is a userland library; every Vela app assembles it."** Rejected. That's the exact failure mode this decision closes — every framework's "we have login helpers" claim leaves authorization scattered across route handlers and UI conditionals. Vela's differentiation is treating auth as architecture, not middleware.
- **"Role-based access control as the primary model."** Rejected. Roles are administrative groupings; the authority actually presented to a component is a capability. RBAC ships as a compilation target (roles → capabilities), not as the primitive. Preserves ABAC / ReBAC / capability-native styles under one policy interface.
- **"Bearer tokens in browser storage."** Rejected. Universal bearer tokens break the capability model's scope + delegation properties and violate the "browser code does not receive a universal bearer token" secure-default. Capability caching in-memory + refresh-token isolation server-side is the shipping shape.
- **"Server-only authorization; UI just hides things."** Rejected. Enforcement at every boundary (route/component/state/data) is non-negotiable — hiding the UI is a presentation choice, not a security boundary. But: policy is defined ONCE and compiled to both sides; developers don't hand-write it twice.
- **"Vela depends on a specific identity provider."** Rejected. Applications depend on the `identity` WIT contract. Provider integration ships as first-party adapters (`@vela/identity-oidc`, `@vela/identity-passkeys`, `@vela/identity-local`, ...) that consumers pick.
- **"Delegation is a Phase-2 concern."** Rejected as a scoping choice; the capability shape MUST accommodate delegation from day one (`delegation-constraints` field on the capability record) even if the runtime doesn't exercise it until later. Retrofitting delegation into a capability model that never planned for it is architectural pain.

### Consequences

- **Vela has a documented identity + authority tier now.** Applications adopt in stages: Phase-1 `identity` WIT + route boundary + local dev identities; later phases add declarative policy grammar, Citadel/FortuneCookie wiring, delegation, live revocation.
- **[D-013](#d-013)'s `CapabilityGrant` is the mount-time slice of D-015's larger model.** No API break — `audience/expires_at/projection_scope` are already capability-shaped. Route + component + data boundaries land alongside without touching the mount-time surface.
- **The identity WIT interface is a new, stable contract.** Land it early so providers can start writing adapters against it; iterate the provider adapters (`@vela/identity-*`) independently.
- **Testing gets its own affordance.** `assert alice can document.read(doc1)` / `assert bob cannot document.write(doc1)` — the policy matrix becomes machine-analyzable. Vela can detect unprotected routes, UI operations without server authority, dead capabilities, always-fail policies, overly broad wildcards, conflicting rules, and state subscriptions broader than route permissions.
- **`vela init` grows an authentication choice.** None / Local dev identity / Passkeys / OpenID Connect / Enterprise SSO / Custom. The generated project includes login/logout routes, session management, principal types, policy definitions, protected examples, dev identities, authorization tests, and audit hooks.
- **Layering is fixed:** Vela application policy → Vela authorization runtime → Citadel capability service → FortuneCookie signed grants → WasmOS identity/transport/storage/audit. Vela developers don't need to understand the full stack to protect a route; the full machinery is available for delegation / attenuated authority / offline grants / workload identity / cross-node authorization.

### Consequences for what's already built

- Existing `CapabilityGrant` (D-013) stays correct and gains a "route-boundary" peer surface. No breaking changes.
- Existing peer adapters (`@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/htmx`, `@wasmos/elena`) do not implement their own authn/authz — they consume from the `identity` host service. Adapter READMEs get a "reads identity from the host, does not implement its own" note.
- `docs/vela-progressive-reactivity.md` gains an auth example (login indicator as `vela.derive(...)` on `identity.current`) — auth state is ordinary reactive state; it composes with the D-014 tier ladder.
- No existing code changes as part of THIS decision. Deferring the actual `identity` WIT + route decorator + policy compiler + Citadel wiring to their own landing PRs keeps the decision itself scoped to architectural commitment.

### Follows-from

- **Phase-1 delivery: `identity` WIT + route boundary + local dev identities.** Roadmap entry to be added to PLAN.md. The MVP is: `identity` interface + `principal` type + `AllowAll`-shaped Phase-1 checker + route boundary `require` decorator (server-side; browser reflection is presentational) + `vela dev --as <name>` + session defaults (cookies + CSRF) + one example demonstrating the contract.
- **Documentation onboarding.** README.md gains an "Auth" section pointing at D-015 + vela-auth.md so contributors know auth is first-class, not an afterthought.
- **Provider adapters ship as separate packages** (`@vela/identity-oidc`, `@vela/identity-passkeys`, `@vela/identity-local`, `@vela/identity-webauthn`, `@vela/identity-enterprise-sso`). Each declares which principal-source it wires into the `identity` interface. Not part of this decision's scope; each adapter is its own landing. Notable existing pieces the adapters build on: [`passkey-server`](../../passkey-server/README.md) (axum-native passkey ceremony + `AuthedPrincipal` extractor + revocation hook — the `@vela/identity-passkeys` server side); [`webauthn-rs`](https://crates.io/crates/webauthn-rs) 0.5 (transitive through passkey-server). ~~OIDC + enterprise SSO adapters TBD as of 2026-08-06 — likely candidates: `openidconnect` crate for OIDC, `samael` or `samuel` for SAML.~~ **Both shipped 2026-08-06** — `identity-oidc` on the `openidconnect`/`jwt-wasm` stack; `identity-enterprise-sso` on `saml-rs = "0.3.0"` (pure-Rust XML-DSIG via `bergshamra`; `samael` rejected on 2026-08-06 due to its hard `xmlsec1`/`libxml2`/`openssl` C-toolchain requirement). See PLAN §14.4.B for both landings' checkpoints.
- **SAML IdP-initiated Single Logout (SLO) shipped 2026-08-08** on `identity-enterprise-sso` as a follow-up to the 2026-08-06 SP-initiated landing. Concretely: `SamlConfig::with_slo_url(url)` opts a provider into SLO; the router installs `POST /identity/saml/{provider}/slo` and `GET /identity/saml/{provider}/slo` (POST binding + HTTP-Redirect binding); a new [`SamlSessionIndex`](../crates/identity-enterprise-sso/src/slo_index.rs) reverse map keyed on `(IdP entity id, NameID, SessionIndex)` correlates the IdP's `<LogoutRequest>` back to the wasmos-auth session ACS minted; on receive the SP verifies the XML-DSIG signature via `saml-rs::Sp::receive_slo`, revokes the matching session(s) via `SessionStore::revoke`, expires the `vela.sid` cookie, and returns a signed `<LogoutResponse>` on the same binding (auto-submit HTML POST form or 302). Security posture: signature verification is mandatory (unsigned + wrong-cert LogoutRequests hard-fail with 401); session-not-found is **fail-open** (idempotence — the state the IdP asked for is already true); repeated LogoutRequests for the same NameID succeed identically; JS side (`packages/identity-enterprise-sso`) grows an opt-in `enableSlo: true` option that reacts to the `?slo-initiated=1` marker on the post-logout redirect to clear the browser-side principal cache. Test coverage: `cargo test -p identity-enterprise-sso` grows 22 → 42 tests (18 unit + 24 integration); `pnpm -F @vela/identity-enterprise-sso test` grows 16 → 22 tests. ~~SP-initiated SLO (the SP kicking off logout with `saml-rs::Sp::start_slo`) remains a follow-up; the public `SamlProvider::sp` handle exposes it for callers who need it today.~~
- **SAML SP-initiated Single Logout (SLO) shipped 2026-08-08** on the same landing day as the IdP-initiated flow above, closing the second SLO direction. Concretely: a new `POST /identity/saml/{provider}/slo/init` route reads the current session cookie, revokes the local wasmos-auth session IMMEDIATELY (the user experiences "logged out" instantly — the subsequent IdP round-trip is confirmation, not gating), mints a signed `<LogoutRequest>` via `saml-rs::Sp::start_slo`, records the outstanding correlation entry (`InResponseTo` → pending snapshot) in a new [`OutstandingSloIndex`](../crates/identity-enterprise-sso/src/outstanding_slo.rs) store (bounded, default 5-minute TTL so a slow / never-responding IdP does not leak correlation state forever; the trait shape mirrors `SamlSessionIndex` — pluggable, in-memory default, swap for Redis / durable KV in multi-node), expires the `vela.sid` cookie, and returns a JSON envelope carrying the binding + action URL + form fields + auto-submit HTML the browser needs to complete the round-trip to the IdP. The existing `/slo` route's SP-initiated finish half (previously returning 501) now runs a real implementation: peeks the `SAMLResponse` XML to extract `InResponseTo`, looks up the outstanding entry, and runs `saml-rs::Sp::finish_slo` with the same strict validation policy the IdP-initiated flow uses (mandatory XML-DSIG signature, mandatory `InResponseTo` correlation, mandatory status check). JS side (`packages/identity-enterprise-sso`) `logout()` grows an opt-in `{ global: true }` argument that POSTs `/slo/init`, reads the JSON envelope, and hands the browser off to the auto-submit form; on any failure — missing wiring, non-2xx, network hop, malformed envelope — falls back defensively to the local-only `/logout` path so the local session ends regardless (SLO fallback is surfaced as `{ tag: "err", val: { tag: "internal", val: "SLO fallback: ..." } }`). Concurrent `logout({ global: true })` calls collapse to one in-flight round-trip. `logout()` / `logout({ global: false })` is unchanged local-only teardown — existing callers keep their existing shape. Security posture matches the IdP-initiated flow: signature verification is mandatory on the receive-`LogoutResponse` (unsigned + wrong-cert responses hard-fail with 401); no matching outstanding entry (either the request expired or the IdP fabricated a response) rejects with 401; the outstanding-SLO store is bounded and self-expiring. Test coverage after the SP-initiated landing: `cargo test -p identity-enterprise-sso` grows 42 → 54 tests (18 → 21 unit — new `outstanding_slo` module — and 24 → 33 integration — SP-init happy path, missing cookie, unknown / opt-out provider, outstanding-entry recording, finish without matching entry, finish without `InResponseTo`, finish with unsigned response, TTL expiration); `pnpm -F @vela/identity-enterprise-sso test` grows 22 → 30 tests (unchanged baseline + 8 new — happy path, local-only compat, missing-wiring fallback, non-2xx fallback, network fallback, concurrent-call collapse, URL-encoding defense, redirect binding). No new Rust deps (uses the existing `saml-rs::Sp::{start_slo, finish_slo}` primitives + `serde_json` already in the crate manifest).
- **Declarative policy grammar is a future decision.** The declarative `require project.manage(project)` / `allow document.read(document) when ...` shape needs its own D-*. **Direction confirmed 2026-08-06: custom DSL that compiles to FortuneCookie grants** (see [D-016](#d-016)) — not Cedar, not Rego. Purpose-built for Vela's role/capability/attribute mix; FortuneCookie grants are the compilation target. Parser + compiler design lands as its own decision (reserved D-017 slot).
- **Citadel + FortuneCookie wiring is cross-repo.** The layering above establishes the boundary; the specific WIT interfaces between Vela's authorization runtime and Citadel are a Citadel-side design + a Vela-side integration decision. Neither ships as part of D-015.
- **Delegation / attenuated authority / live revocation are all in-scope for THIS model but out-of-scope for the initial landing.** The capability shape accommodates them from day one (see Closed alternatives); the runtime enforces them when Citadel exposes the machinery.
- **Passkey adapter's PKCS#11-mode landed 2026-08-08 as an opt-in feature.** The `@vela/identity-passkeys` adapter (Rust + JS) gained an opt-in path for the sibling [`pkcs11-webauthn-adapter`](../../pkcs11-webauthn-adapter/README.md) wasm component — the Layer-4 stack that lets a browser-hosted wasm component use `navigator.credentials.{create, get}` as a subset of `pkcs11:host`. **Rust:** new `pkcs11-webauthn` Cargo feature on `identity-passkeys` (OFF by default) unlocks `crate::pkcs11_adapter` with `Pkcs11ModeConfig` / `Pkcs11WiringPlan` / `validate_sibling_wit`. Uses `include_str!` on the sibling's `wit/world.wit` as a compile-time sibling-checkout probe (clear "no such file" error when the sibling is absent); no `[dependencies]` entry because the sibling is a `cdylib` wasm component, not a host-consumable Rust library. **JS:** new `@vela/identity-passkeys/pkcs11-mode` subpath export surfaces `assertPkcs11Enabled()` (throws a `Pkcs11ModeNotEnabledError` with a readable diagnostic when the `@tegmentum/wasi-polyfill` `webauthn-bridge` plugin isn't wired), `isPkcs11ModeEnabled()`, and `pkcs11WiringDescriptor()` (peer of the Rust `Pkcs11WiringPlan`). Zero impact on consumers not opting in — no new deps, no toolchain requirements, mainline `passkey-server` flow unchanged. Aligns with D-015 §"Provider adapters ship as separate packages": PKCS#11-mode is a niche integration (meaningful only for wasm components that already consume `openssl-provider-wit`) and does not belong on the mainline opt-out path. See `crates/identity-passkeys/README.md` §"PKCS#11-mode (opt-in)" and PLAN.md §14.4.B for the full recipe.

---

## D-016 — Provider-neutral authorization interface; FortuneCookie as canonical implementation

**Status:** accepted, 2026-08-06
**Affects:** [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md), [vela-auth.md](./vela-auth.md), [vela-framework.md](./vela-framework.md)
**Depends on:** [D-002](#d-002), [D-006](#d-006), [D-013](#d-013), [D-014](#d-014), [D-015](#d-015)
**External:** [~/git/fortunecookie/](../../fortunecookie/README.md) — portable executable capabilities for distributed authorization

### Decision

Vela defines a **provider-neutral `authorization-provider` WIT interface** and adopts [FortuneCookie](../../fortunecookie/README.md) as the **canonical implementation**. Applications write declarative `require capability(resource)`; the runtime translates that to an `authorize()` call on the active provider. FortuneCookie ships as `@vela/authz-fortunecookie`; an in-process `@vela/authz-dev` provider ships alongside for development and for applications that don't need the full distributed authority machinery. Custom providers (enterprise policy engines, host-provided authorization, session/RBAC providers) plug into the same interface.

The full architectural outline lives at [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md); this decision binds implementation to its constraints.

Concretely, five properties bind implementation:

1. **Provider-neutral interface.** `authorization-provider` WIT exposes `authorize(request) -> result<decision, error>` + `derive(authority, restriction) -> result<authority, error>`. Every provider implements this contract; consumers depend on the interface, not any provider.
2. **FortuneCookie is the canonical implementation, not a hard dependency.** Applications MAY use `@vela/authz-fortunecookie` for portable, delegable, cryptographically-verifiable authority; they MAY use `@vela/authz-dev` for a small standalone site; they MAY plug custom providers. Vela does not force the full WasmOS/Citadel stack.
3. **Vela speaks in principals, resources, actions, policy.** Not in `verify_fc_signature` / `inspect_caveat` / `resolve_issuer_key`. The provider's raw machinery is directly accessible for advanced cases, but ordinary applications write only the declarative surface.
4. **Attenuated grants across component boundaries.** Session authority (`project.admin:alpha`) is never passed whole to a document component; the runtime derives a narrower grant (`document.write:doc-123`) via the provider's `derive()`. Composes with D-002's WIT wire and D-006's instance-name scope.
5. **Identity and authority are separate.** FortuneCookie grants do NOT carry profile fields (display name, preferences, org metadata, email) unless policy requires them. The identity provider owns identity; the authorization provider owns authority; policy decides which fields cross the boundary.

### Closed alternatives

- **"FortuneCookie is Vela's public API."** Rejected. That collapses Vela's incremental-adoption story from D-014 — a small standalone site or a React consumer loading WasmOS would have to deploy the entire trust infrastructure on day one. FortuneCookie is the mechanism BELOW; the declarative `require ...` surface is what Vela developers see.
- **"No provider abstraction; only support FortuneCookie."** Rejected. The abstraction is cheap and preserves alternatives (dev provider, session/RBAC, enterprise, custom). Locking in one provider architecturally is a mistake even when that provider is the strongest option.
- **"Session cookies obsolete FortuneCookie."** Rejected. Sessions and FortuneCookie coexist per the layering: browser cookie → session → FortuneCookie authority set (server-backed) OR browser/component carries an attenuated FortuneCookie (holder-carried) OR WasmOS identity service → locally cached grants (WasmOS-local). Vela picks the representation based on deployment and threat model, not universal transport.
- **"FortuneCookie replaces the policy engine."** Rejected. Policy engines decide whether authority MAY be issued or exercised. FortuneCookie represents authority that WAS granted. They compose; they don't compete.
- **"Delegation ships in Phase 3, so the capability shape doesn't need to accommodate it now."** Rejected. Same reasoning as D-015: retrofitting delegation into a capability model that never planned for it is architectural pain. The FortuneCookie grant shape carries `delegation-constraints` from day one even though runtime enforcement lands later.

### Consequences

- **Vela has one authority representation for browser + server + WasmOS + native hosts.** No more per-host authority formats; the FortuneCookie grant crosses transport boundaries unchanged.
- **[D-013](#d-013)'s `CapabilityGrant` is a proper subset of the FortuneCookie grant shape.** Same fields (audience / expires_at / projection_scope) carry through; new fields (delegation-constraints / revocation-handle / issuer signature) layer on additively. No API break; consumers of D-013's runtime shape continue to work while gaining access to the deeper capability model.
- **`vela init` grows a provider choice.** In-process dev provider (default) / FortuneCookie / custom. Downstream additions (`@vela/authz-oidc-session-backed`, etc.) plug in without changing the developer-facing shape.
- **FortuneCookie's own status is upstream.** Its README describes it as draft with no production runtime yet. Vela's Phase-2 landing depends on FortuneCookie reaching production readiness. Phase-1 (`authorization-provider` interface + dev provider) is independent.
- **Adapter READMEs stay honest.** Every peer-framework adapter (`@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/htmx`, `@wasmos/elena`) reads the current provider from the host; adapters do not embed a provider.

### Consequences for what's already built

- Existing `CapabilityGrant` (D-013) stays correct. It ships as the effective in-process dev provider's capability shape; the FortuneCookie provider layers on the additional fields.
- No existing code changes as part of THIS decision. Deferring the actual `authorization-provider` WIT + dev provider + FortuneCookie provider to their own landing PRs keeps the decision scoped to architectural commitment.
- The [vela-auth.md](./vela-auth.md) outline references the provider abstraction; the [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md) outline references the layering above.

### Follows-from

- **Phase 1 — Provider-neutral interfaces + dev provider.** `authorization-provider` WIT interface + `@vela/authz-dev` in-process provider + one example demonstrating `require ...` translation to `authorize()` calls. FortuneCookie is not yet wired. Roadmap entry to add to PLAN.md alongside D-015's Phase-1.
- **Phase 2 — FortuneCookie as reference implementation.** `@vela/authz-fortunecookie` ships as the canonical provider. Consumers pick between it and the dev provider via `vela init`. Basic verification + grant issuance work; delegation is present in the capability shape but not yet enforced.
- **Phase 3 — Deep runtime integration.** Attenuation across component calls (D-002's WIT wire carries attenuated grants); delegation between users / services / agents; offline authority with bounded intervals; live revocation via Citadel; migration-aware caveats (a workload that migrates across WasmOS instances re-checks its grants at the destination).
- **Declarative policy grammar remains a separate future decision.** D-015's follows-from noted this; D-016 also depends on it (the `require project.manage(project)` surface is what the runtime translates to `authorize()` calls). **Direction confirmed 2026-08-06: custom DSL that compiles to FortuneCookie grants** — not Cedar, not Rego. Reserved slot: D-017.
- **Citadel integration is cross-repo.** Trust, issuance, revocation, and audit machinery live in Citadel; the specific WIT interfaces between Vela's authorization runtime and Citadel are a Citadel-side design + a Vela-side integration decision. Not shipped as part of D-016.
- **FortuneCookie itself may need contributions.** The upstream repo is draft; Vela's Phase-2 landing may require specific WIT interfaces or verifier features FortuneCookie hasn't shipped yet. Coordinate upstream via issues / PRs, not by forking.

---

## D-017 — Custom policy DSL that compiles to FortuneCookie grants

**Status:** accepted, 2026-08-07
**Affects:** [wasmos-policy crate](../crates/wasmos-policy/), [PLAN.md §14.4.D](../PLAN.md), [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md)
**Depends on:** [D-015](#d-015), [D-016](#d-016)

### Decision

Vela ships a **custom, purpose-built declarative policy DSL** — parsed by a hand-rolled recursive-descent parser, compiled to `wasmos_auth::Authority` records (the FortuneCookie grant shape landed by [D-016](#d-016)), and evaluated by a small tree-walking runtime that implements `wasmos_auth::provider::RuntimeAuth`. A parsed+compiled policy IS a valid provider — consumers plug it in wherever `DevProvider` fits (the `require!` macro, session middleware, extractor-gated axum routes).

The DSL is small (a 7-line grammar summary; see the [`wasmos-policy` crate README](../crates/wasmos-policy/README.md)), text-first, hand-editable, and version-controllable per policy file. Grammar highlights:

- `policy "<name>" { ... }` — top-level scope; the name flows into `AuthorizationDecision::policy` as the audit identifier.
- `allow <ns>.<op>(<var>)` / `deny <ns>.<op>(<var>)` — one rule per line.
- `if <expr>` / `on <expr>` — predicate clauses; `on` is a stylistic alias for `if` (both AND when combined).
- `<facet>.<field>` — access to `principal.*`, `resource.*`, `action.*`, `context.*` fields; the runtime substitutes from the `AuthorizationRequest`.
- `==` / `!=` / `and` / `or` / `not` / parentheses; string / numeric / boolean literals; `#`-to-end-of-line comments; standard string escapes.
- `*` in the action-namespace slot matches any namespace with the given operation; richer wildcards are Phase-2.

Concretely, four properties bind implementation:

1. **The compilation target is FortuneCookie-shape `Authority` records — not a bespoke policy tree.** Each `allow` rule becomes one `Authority` with the DSL's `<ns>` in `scope`, `<op>` in `operation`, `<var>` in `resource`, `issuer = "vela:policy-dsl"`, and the predicate as a caveat under `vela:policy`. `deny` rules layer on a `vela:policy-effect = deny` caveat. The runtime evaluator consumes the same `Authority` list a Phase-2 `@vela/authz-fortunecookie` provider will consume; the DSL handoff is stable at the grant boundary.
2. **Predicates ride the wire as expression strings, not as pre-eliminated tables.** The compiler serializes each predicate to a compact prefix-form s-expression under the `vela:policy` caveat key. The runtime keeps the parsed AST for hot-path speed but the caveat string is the authoritative encoding — a downstream FortuneCookie verifier that receives the `Authority` can re-parse and re-evaluate without the compiler in scope. Complexity constraint: the caveat carries its own compact evaluator; static predicate elimination is out of scope.
3. **Deny overrides allow.** The runtime scans all matching rules for a request. If any matching `deny`'s predicate is true, the decision is `Deny` (with the originating rule's revocation-id surfaced as the policy id). Only if no `deny` fires does a matching `allow` win. This is standard XACML-style precedence; makes the security-first case ("locked → nobody writes") readable at the top of the policy file.
4. **Fail-closed default.** A request that matches no rule is denied with policy id `<name>#no-match`. Deliberately different from `DevProvider`'s permissive default: the policy provider is opt-in, so the author's declared rules ARE the surface area. `DevProvider` remains the permissive fallback for development.

### Closed alternatives

- **Cedar.** Rejected. Over-scoped to Vela's needs (Cedar's schema + entity model + templates carry weight Vela doesn't need for the role/capability/attribute predicates Phase-1 targets), brings its own execution model that would complicate the runtime, and — more importantly — doesn't compile cleanly to `Authority` records. Vela's authorization interface commits (D-016) already fix the grant shape; a policy language whose native output is a different shape adds a translation layer nobody wants to maintain.
- **Rego (Open Policy Agent).** Rejected. Datalog-oriented — semantic mismatch with the capability-attenuation shape Vela wants. Large runtime for what Vela actually needs. Would require running Rego alongside the WIT-native `authorization-provider` interface, which negates D-016's provider-neutral commitment.
- **Embedding policy directly in Rust source (or in `PolicyMap`).** Rejected. Loses hot-reload without a recompile, loses non-developer authoring (a security engineer can read/edit a `.policy` file; they can't hand-edit `HashMap` initializations), and loses the "policy file is version-controllable, diff-able, code-reviewable" property the declarative shape delivers. `PolicyMap` stays as the low-effort in-code shape for `DevProvider`; the DSL is the declarative surface for `PolicyProvider`.
- **JSON / YAML / TOML policy schemas.** Rejected. All three encode the tree awkwardly (nested `and`/`or` becomes a mess of arrays-of-objects), invite quoting confusion for predicate strings, and are strictly worse than a bespoke text grammar for a language a human writes. The compiled `Authority` records ARE JSON-serializable via `serde` — the wire form is JSON; the AUTHORING form is not.
- **A proc-macro / attribute-based Rust surface (`#[policy(...)]`).** Rejected. Would tie policy authoring to a Rust build, defeating the file-based / hot-reloadable / non-developer-authoring intent. The runtime is a Rust crate; the authoring surface is not.

### Consequences

- **The `wasmos-policy` crate ships.** Parser + compiler + runtime evaluator + `RuntimeAuth` impl + one worked example (`examples/authz_policy_server.rs`, port 8095). Test suite: 65 unit + integration tests covering happy paths, error paths with line + column verification, deny-override precedence, wildcard matching, missing-field semantics, and full end-to-end through the trait.
- **Consequences: shipped 2026-08-07 (Phase-2).** The Phase-2 grammar extensions listed under Follows-from below all landed the same day as the Phase-1 core. Concretely:
  - **Per-policy versioning.** `policy "..." version "2.1.0" { ... }` — surfaced via `PolicyProvider::version() -> Option<&str>`. Metadata only in Phase-2 (no semver-range enforcement); the value flows into audit records + authoring tools.
  - **`import` of shared predicate libraries.** `import "std/roles" as roles` + `roles.is_editor` in a condition. The runtime auto-registers `std/roles` (`is_editor`, `is_admin`, `is_owner`); additional libraries register via `PolicyProvider::with_predicate_library("<path>", <map>)`. Missing imports are compile-time errors (`CompileError::UnknownPredicateAlias`). Cycles are impossible — imports are pure lookups.
  - **Richer wildcards.** `*` in the operation slot (`document.*(id)`) and in the resource slot (`document.read(*)`). Deny-overrides-allow precedence composes with wildcards without change — Vela does NOT do longest-match-wins. Facet-key wildcards in comparisons (`principal.claim["*"]`) remain deferred (Phase-3).
  - **Temporal caveats.** `until <RFC3339 | duration | facet>` and `while <expr>`. Duration forms have bind-time semantics: `until 24h` means "the deadline is 24 hours after the policy is LOADED", not "24 hours after the request arrives" (`PolicyProvider::load_time()` surfaces the anchor). Absolute RFC3339 forms do not depend on load time. Test seam is `PolicyProvider::from_compiled_with_clock` / `with_clock`. Fail-closed defaults: unparseable RFC3339, missing facet values, and false `while` predicates all deactivate the rule.
  - **Second worked example.** `examples/authz_policy_v2_server.rs` on port 8096 loads `examples/policy/document-editor-v2.policy` and gates three demo routes (read/write/approve) — the `approve` route exercises the operation-slot wildcard's break-glass path. Phase-1's server on 8095 is unchanged.
  - **Test suite grew to 108 unit + integration tests + 1 doctest** (parser 51, compiler 19, runtime 38, doctest 1). All green under `cargo test -p wasmos-policy`.
- **Policy files are version-controllable.** A `.policy` file lives next to Rust source; policy changes are code-reviewable diffs.
- **Downstream FortuneCookie provider (Phase-2 of D-016) consumes the same `Authority` records.** The `@vela/authz-fortunecookie` provider that lands with D-016 Phase-2 gets the DSL-emitted grants for free; the compiled caveats travel on the same authority records the FortuneCookie verifier will inspect.
- **The `require!` macro surface is unchanged.** Handlers written against `DevProvider` swap to `PolicyProvider` by changing one `SharedAuth` line at wiring time; the macro call sites don't move.
- **The compiled `Authority` list can be inspected + JSON-dumped for debugging.** `PolicyProvider::compiled()` exposes the underlying `Compiled { policy, authorities, predicates }` triple. Useful for a future ops UI that shows "which rules matched this request and why".
- **Editor tooling shipped 2026-08-07 (tree-sitter + textmate).** [`tooling/tree-sitter-wasmos-policy/`](../tooling/tree-sitter-wasmos-policy/) covers Neovim / Emacs / Zed / Helix; [`tooling/vscode-wasmos-policy/`](../tooling/vscode-wasmos-policy/) covers VSCode via a textmate bundle. Both grammars target the full D-017 Phase-2 syntax (the initial landing covered Phase-1 only; the Phase-2 delta — `version`, `import`, richer wildcards, `until`/`while` temporal caveats, `<alias>.<name>` predicate references — shipped the same day). 53 tree-sitter corpus tests covering every construct (30 Phase-1 + 20 Phase-2 positives + 3 Phase-2 negatives with expected `ERROR` node shapes); textmate scope coverage documented in the extension README.
- **Language Server Protocol shim shipped 2026-08-07 (Phase-3).** [`crates/wasmos-policy-lsp/`](../crates/wasmos-policy-lsp/) — a `tower-lsp`-based stdio LSP server that reuses the `wasmos-policy` parser + compiler as a library. Delivers the four features D-017 Follows-from prescribed: parser + compiler diagnostics (Error), unused-import + orphan-deny warnings, facet-field + keyword + predicate-name autocomplete, hover-inspection rendering the compiled `Authority` as a fenced JSON block, and go-to-definition for imported predicates (peer `.policy` header when the sibling file is present; fallback to the current file's `import` line otherwise). 40 tests (19 unit + 21 integration) exercise the analyses through an in-process `TestHarness` — no real stdio, no external LSP client needed. [`tooling/vscode-wasmos-policy/`](../tooling/vscode-wasmos-policy/) gained a `vscode-languageclient` shim that spawns the binary; Neovim / Zed / Helix / Emacs plug in through generic stdio LSP config documented in the crate's README.
- **LSP quality-of-life features shipped 2026-08-07 (Phase-4).** Four QoL landings extend the Phase-3 shim: (1) code actions — a `QuickFix` that inserts `import "std/roles" as roles` when the buffer uses a stdlib-mapped alias without an explicit import (only stdlib pairs surface as candidates; user-defined unknown aliases stay the author's decision); (2) rename refactoring — `textDocument/rename` on an alias identifier rewrites every occurrence in the file (both the `import "…" as <alias>` binding AND every `<alias>.<name>` reference); `textDocument/prepareRename` rejects facet roots and predicate-name halves as out-of-scope for Phase-4; (3) format-on-save — new [`wasmos_policy::format_source`](../crates/wasmos-policy/src/format.rs) pretty-printer (two-space indent, canonical operator spacing, blank line between rules, comments preserved verbatim, idempotent by construction); LSP `formatting` returns a whole-document `TextEdit`; range formatting is deferred; (4) semantic tokens — an LSP-standard delta-encoded token stream that colorises by AST role (predicate refs distinct from facet accesses, alias namespaces distinct from action namespaces, facet fields distinct from ordinary strings), additive to the tree-sitter / textmate grammar. LSP crate grows 40 → 71 tests; `wasmos-policy` crate grows 148 → 156 tests. VSCode extension bumped 0.2.0 → 0.4.0 — no source changes needed on the extension side; `vscode-languageclient` picks up the new features automatically once the server advertises them in its `initialize` response.
- **Membership-list DSL rule exercised in a real app 2026-08-08 (Phase-3 chat rewrite).** The third Phase-3 rewrite (see [`docs/vela-phase-3-chat.md`](./vela-phase-3-chat.md)) is the first in-application consumer of a `principal.<list>` facet membership check — `allow message.send(message) if action.target_channel in principal.channel_memberships` at [`examples/vela-chat/policy/chat.policy`](../examples/vela-chat/policy/chat.policy). The `.policy` file is the source of truth; the JS-side check hard-codes the equivalent `Set.has(channelId)` evaluation on a per-user memberships map materialized from the `channel_members` dataset table, with the same `TODO` marker pointing at the file that kanban uses. The admin-only channel case is handled implicitly by membership (non-admins aren't in the `admins` channel's `channel_members` rows), matching the DSL's "unmatched requests are denied (fail-closed)" precedence. Kept documented so a reviewer diffs the JS mirror against the file and the swap to a compiled-record consumer stays mechanical.
- **Per-column DSL rule exercised in a real app 2026-08-08 (Phase-3 kanban rewrite).** The second Phase-3 rewrite (see [`docs/vela-phase-3-kanban.md`](./vela-phase-3-kanban.md)) is the first in-application consumer of the D-017 grammar's per-column authorization pattern. The demo's [`examples/vela-kanban/policy/kanban.policy`](../examples/vela-kanban/policy/kanban.policy) uses `allow card.move(card) if action.target_column != "in-review" or principal.role == "admin"` — combining a context-facet-scoped comparison against `action.target_column` with a role-facet check via `principal.role`. The `.policy` file is the source of truth; the JS-side check hard-codes the equivalent evaluation with a `TODO` pointing at the file, pending a JS-side `wasmos-policy` runtime (a `@vela/policy` compiled-record consumer would replace the mirror with a `policy.check(...)` call). Kept documented so the mirror stays diff-reviewable and the swap is a mechanical edit.
- **Four-rule article-lifecycle DSL rule set exercised in a real app 2026-08-09 (Phase-3 CMS rewrite).** The fifth Phase-3 rewrite (see [`docs/vela-phase-3-cms.md`](./vela-phase-3-cms.md)) is the first in-application consumer of a FOUR-rule set covering the full CRUD-ish lifecycle of a resource — `article.read` + `article.edit` + `article.create` + `article.publish` at [`examples/vela-cms/policy/cms.policy`](../examples/vela-cms/policy/cms.policy). Distinct from every prior Phase-3 landing (kanban's per-column rule gated on action context; chat's membership rule gated purely on a list-facet check; github-viewer's per-resource visibility rule composed context + list-facet as alternatives) — this landing composes THREE facets (action.target_status + action.target_author + principal.role) across four rules with a mixture of `==`, `or`, and `in`-style membership checks, and demonstrates that a stricter gate (`article.publish`, which requires the caller be the article's own author) composes cleanly on top of a looser gate (`article.edit`, which admits any admin) without duplicating the predicate machinery. The `.policy` file is the source of truth; the JS-side checks in `evaluateArticleRead` + `evaluateArticleEdit` + `evaluateArticleCreate` + `evaluateArticlePublish` (`src/main.mjs`) hard-code the equivalent evaluation with the same `TODO` marker pointing at the file that the sibling Phase-3 landings used. Also the FIRST Phase-3 landing that composes rich-text + blob-store + dataset (read + write) + policy DSL in a single application shell — every prior demo exercised at most three of those four axes at once. Kept documented so the mirror stays diff-reviewable and the eventual swap to a compiled-record consumer stays mechanical across all four rule bodies.
- **Private-repo visibility rule exercised in a real app 2026-08-09 (Phase-3 GitHub-viewer rewrite).** The fourth Phase-3 rewrite (see [`docs/vela-phase-3-github-viewer.md`](./vela-phase-3-github-viewer.md)) is the first in-application consumer of the D-017 grammar's per-resource visibility pattern combined with a `principal.<list>` membership facet — `allow repo.read(repo) if action.target_visibility == "public" or action.target_repo in principal.collaborator_repos` at [`examples/vela-github-viewer/policy/github-viewer.policy`](../examples/vela-github-viewer/policy/github-viewer.policy). Distinct from kanban's per-column rule (which gates on action context alone) and chat's membership rule (which gates purely on a list-facet check) — this one composes an action-context predicate (`action.target_visibility == "public"`) with the list-facet membership check as alternatives (`or`). The rule is applied transitively to `file.read`, `commit.read`, and `issue.read` (four rule copies, same predicate, different subject) so any subroute of a private repo inherits the collaborator gate. The `.policy` file is the source of truth; the JS-side check hard-codes the equivalent evaluation in `evaluateRepoRead` (`src/main.mjs`), with the same `TODO` marker pointing at the file that kanban + chat use. Deliberate 404-shape (denied `repo.read` produces the same "not found" empty state a nonexistent repo would produce) documented in the rule's comment header; this pattern matters for authorization DSLs generally because a "you don't have access" leak enables URL-based enumeration of private resource ids.
- **LSP quality-of-life follow-up shipped 2026-08-08 (Phase-5).** Three follow-up landings close out the Phase-4 "Still deferred" list: (1) workspace-wide rename — `textDocument/rename` on an alias now rewrites every peer `.policy` file that binds the SAME library path; a new [`workspace::WorkspaceIndex`](../crates/wasmos-policy-lsp/src/workspace.rs) tracks roots (from `initialize`'s `workspaceFolders`, else the parent directory of the first opened file) and caches source text keyed by URI, refreshed on `didOpen` / `didChange` / `didClose` / `didChangeWatchedFiles` / `didChangeWorkspaceFolders`; peers that bind the alias to a different library are left alone (isolation), and parse-error peers + peers that use the alias without importing it are skipped with a `LogMessage` note; (2) range formatting — new [`wasmos_policy::format_range`](../crates/wasmos-policy/src/format.rs) reformats only the top-level construct(s) covered by a byte range (`policy "…" {` header, individual `import` lines, individual `allow` / `deny` rules; empty range at cursor formats the containing construct; out-of-range content preserved verbatim); LSP `range_formatting` handler wires it up; (3) formatter configuration knobs — new [`wasmos_policy::FormatOptions`](../crates/wasmos-policy/src/format.rs) with five fields (`indent`, `blank_lines_between_rules`, `operator_spacing`, `import_alignment`, `trailing_newline`); LSP `formatting` handler consumes LSP-standard `FormattingOptions` (`tabSize`, `insertSpaces`) plus `wasmos-policy.formatter.*` extension fields; idempotent per-options (`format(format(x, opts), opts) == format(x, opts)` verified across every legal combination); default `format_source(src)` is byte-identical to the Phase-4 output. LSP crate grows 71 → ~93 tests; `wasmos-policy` crate grows 156 → ~170 tests. VSCode extension bumped 0.4.0 → 0.5.0 — adds four `wasmos-policy.formatter.*` config entries; the existing `synchronize.fileEvents` registration already wires `didChangeWatchedFiles`.

### Consequences for what's already built

- The `DevProvider` in `wasmos-auth` stays as the zero-config fallback. `wasmos-policy::PolicyProvider` is an alternative that consumers opt into when they want declarative policy. No API break — both implement `RuntimeAuth`, both accept the same `AuthorizationRequest`, both return the same `AuthorizationDecision`.
- One small surface addition in `wasmos-auth`: `provider::derive_impl_public` — a public thin wrapper around the previously crate-private `derive_impl`, so downstream providers (`PolicyProvider`, future `@vela/authz-fortunecookie`) can honor the same delegation-constraint contract without duplicating the logic.
- No changes to the WIT `authorization-provider` interface. The DSL is a Rust-side authoring convenience; the wire shape (`authority`, `authorization-request`, `authorization-decision`) is what D-016 already fixed.

### Follows-from

Deferred beyond Phase-2 (still open work):

- ~~**Language Server Protocol shim** (Phase-3). LSP server that publishes diagnostics from the parser + compiler, autocomplete for facet fields, go-to-definition for imported predicates, and hover-inspection of the compiled `Authority` for the rule under the cursor.~~ Shipped 2026-08-07 as [`crates/wasmos-policy-lsp/`](../crates/wasmos-policy-lsp/); see the Phase-3 landing note above under Consequences.
- ~~**Editor grammar files.** Tree-sitter grammar + textmate bundle for syntax highlighting in editors that don't run the LSP.~~ Shipped 2026-08-07 under [`tooling/tree-sitter-wasmos-policy/`](../tooling/tree-sitter-wasmos-policy/) + [`tooling/vscode-wasmos-policy/`](../tooling/vscode-wasmos-policy/); ~~a follow-up wave extends both to the Phase-2 grammar delta documented in `crates/wasmos-policy/README.md`~~ Phase-2 delta shipped 2026-08-07 — both grammars now cover `version` / `import` / richer wildcards / `until` / `while` / predicate references. ~~A subsequent follow-up wave will cover the Phase-3 grammar delta (indexed facet access + predicate references with arguments).~~ Phase-3 delta shipped 2026-08-07 — both grammars now also cover `<facet>.<field>["<key>"]` indexed access (including the `["*"]` wildcard spelling) and `<alias>.<name>(<arg>, ...)` predicate reference arguments, with 79 tree-sitter corpus tests (all green — 30 Phase-1 + 23 Phase-2 + 26 Phase-3), a Phase-3 scope-coverage extension in the textmate grammar (`punctuation.section.brackets.*` for `[` / `]`, arg-list parens inheriting group scopes, arg separator inheriting `punctuation.separator`), and a VSCode extension bump from 0.2.0 to 0.3.0.
- ~~**Facet-key wildcards in comparisons.** `principal.claim["*"]` — matches any claim key, useful with `!=` for "any claim present". Deferred out of Phase-2 because the indexed-comparison shape requires more design work than the wildcard-slot extension; Phase-3.~~ Shipped 2026-08-07 (D-017 Phase-3). New AST variant `Expr::Index { facet, field, key }` with `IndexKey::Exact(<uri>)` and `IndexKey::Wildcard`; `principal.claim[<key>]` reads claims by URI, other facets read composite context entries. Wildcard comparisons are existential (`principal.claim["*"] != ""` reads as "at least one non-empty claim present"). Compiled caveats distinguish the two forms as `(idx <facet> <field> "<key>")` vs `(idxw <facet> <field>)`.
- ~~**Predicate references with arguments.** `roles.is_owner_of(resource)` — Phase-2 predicates are zero-arg; the arg surface lands in Phase-3.~~ Shipped 2026-08-07 (D-017 Phase-3). `PredicateFn` signature became `Fn(&AuthorizationRequest, &[PredicateValue]) -> bool`; args are evaluated in the caller's scope and passed to the closure in source order. Stdlib adds `roles.is_owner_of(<owner-value>)` — the arg-carrying sibling of `roles.is_owner`. Phase-2 zero-arg encoding is byte-identical; arg-carrying calls encode as `(pred <alias> <name> <arg1> <arg2> ...)` on the caveat wire.
- ~~**Version-range matching semantics.** Phase-2's `policy "..." version "..."` header is metadata only. A future landing will let a runtime reject a policy authored against an incompatible grammar version, or a policy that requires a predicate library it doesn't have.~~ Shipped 2026-08-07 (D-017 Phase-3). `PolicyProvider::require_version(&str) -> Result<(), VersionError>` accepts any `semver::VersionReq` range (`">=2.0.0, <3.0.0"`, `"^2.1"`, ...) and returns structured failures (`NotDeclared` / `UnparseableVersion` / `UnparseableRequirement` / `Mismatch { required, actual }`). `PolicyProvider::version_semver()` returns the parsed `semver::Version`. Adds `semver = "1"` as a crate dep.
- ~~**LSP code actions (auto-import an alias).** Phase-4 candidate: when the compiler surfaces an unknown-alias diagnostic and the alias maps to a known stdlib library, offer a QuickFix that inserts the corresponding `import` line at the top of the file.~~ Shipped 2026-08-07 (D-017 Phase-4). `analysis::compute_code_actions` emits a `QuickFix` for stdlib-mapped aliases that lack an explicit import; the stdlib map is hardcoded to the single pair `roles → std/roles` (in sync with `wasmos_policy::STD_ROLES_PATH`).
- ~~**LSP refactorings (rename an alias across a file).** Phase-4 candidate: `textDocument/rename` on an alias identifier rewrites the `import "…" as <alias>` binding plus every `<alias>.<name>` reference; `prepareRename` gates the client's rename UI.~~ Shipped 2026-08-07 (D-017 Phase-4). Buffer-local rewrite of alias occurrences; facet roots + predicate names are rejected as out-of-scope. Workspace-wide cross-file rename is deferred to Phase-5 (needs workspace-symbol machinery).
- ~~**LSP format-on-save + semantic tokens.** Phase-4 candidate: canonical whole-buffer pretty-printer + AST-role-based semantic-token colouring.~~ Shipped 2026-08-07 (D-017 Phase-4). New [`wasmos_policy::format_source`](../crates/wasmos-policy/src/format.rs) module — opinionated + non-configurable; idempotent by construction. Semantic tokens are additive to the tree-sitter / textmate grammars; the LSP crate registers an 11-type legend and emits delta-encoded tokens per LSP standard.

---

## D-018 — D3 as WasmOS's visual encoding layer over live data

**Status:** accepted, 2026-08-06
**Affects:** [vela-d3-integration.md](./vela-d3-integration.md), [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-styling-ir.md](./vela-styling-ir.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md)
**Depends on:** [D-002](#d-002), [D-004](#d-004), [D-008](#d-008), [D-010](#d-010), [D-011](#d-011), [D-013](#d-013), [D-014](#d-014), [D-015](#d-015), [D-016](#d-016)

### Decision

Vela adopts D3 as the **visual encoding + interaction layer** over WasmOS-owned data, computation, persistence, synchronization, and capabilities. D3 is not treated as a charting library embedded in a JavaScript application — it is a programmable projection from data + state into browser-visible structure, and WasmOS owns everything beneath that projection. The full architectural outline lives at [vela-d3-integration.md](./vela-d3-integration.md); this decision binds implementation to its constraints.

Concretely, six properties bind implementation:

1. **The architectural split is fixed.** WasmOS owns: data, computation, persistence, synchronization, capabilities. D3 owns: visual encoding, interaction. Any Vela visualization component either respects that split or is not a Vela visualization component.
2. **Data sources are WIT-declared.** A `dataset` interface (per outline idea #1) exposes `query` + `subscribe`; renderers consume tables + deltas without knowing whether the source is DuckDB, DBSP, Zenoh, a CRDT, a local file, or a remote WasmOS instance.
3. **Selection is a first-class relation, not an ad-hoc JS object.** Per outline idea #9 (flagged as "the strongest conceptual idea" in the source material). Linked views become ordinary relational queries against the selection namespace; DBSP recomputes dependents. Custom event buses and application-state frameworks are not needed for cross-visualization sync.
4. **Visualization components implement a portable ABI.** Per outline idea #6. A `visualization` WIT interface (`set-data` / `apply-delta` / `set-selection` / `resize`) lets the same visualization run in Vela / React / Vue / Svelte / WasmMachine / a VS Code panel / a native WebView / remotely.
5. **Enter / update / exit are DBSP deltas.** Per outline idea #3. The correspondence between D3's `enter/update/exit/key/transition` and incremental dataflow's `positive-delta/paired-deltas/negative-delta/relational-identity/interpolation` is formalized, not accidental.
6. **Expensive computation moves out of JavaScript.** Force simulations, geographic projections, large graph layouts, spatial indexing, clustering, contour generation, computational geometry — Wasm components (probably Rust); D3 handles DOM/SVG/Canvas presentation. The compute component can run locally, in a worker, in another WasmOS instance, or migrate under resource pressure.

### Closed alternatives

- **"D3 is just another JS dep; consumers pick their own charting."** Rejected. The value of Vela + D3 is the architectural split (WasmOS below, D3 above) — leaving that undocumented reproduces every JS dashboard framework's structural mistake of mixing data ownership with visual encoding. Vela's contribution IS the split; adopting D3 without the split adds nothing.
- **"Replace D3 with a Wasm-native charting library."** Rejected. D3's expressive power is huge; the JS ecosystem around it is huge. A Wasm-native replacement would have to justify itself against 15 years of D3 idioms. Better to make D3 a first-class renderer in a portable visualization ABI and let consumers pick.
- **"Ship a visualization DSL that generates D3 code."** Partially rejected: the visualization IR (outline idea #10) IS a DSL, but it's an *IR* — a portable intent representation, not a codegen target for D3 specifically. The CSS-backend / native-backend / terminal-backend pattern from D-011's Styling IR applies here too: D3 is one of several renderers.
- **"Selection state stays as JS objects; relational-selection is over-engineering."** Rejected as the failure mode of every existing dashboard framework. Cross-view synchronization via custom event buses is a well-documented failure surface (stale-selection bugs, race conditions, half-linked views). The relational model composes with the rest of the WasmOS data machinery — same querying, same subscription, same authority scope.
- **"Fold visualization into the Styling IR."** Rejected. The Styling IR (D-011) is about *how things look*; the visualization IR is about *what data-to-visual mapping applies*. They compose (chart palette roles live in the styling role catalog per D-011's "How to add a role" process) but the two IRs answer different questions.

### Consequences

- **Vela has a documented visualization tier ladder.** Ordinary D3 usage stays supported (no Vela involvement). Higher tiers (visualization component / linked selection / visualization IR / observability shell) opt in as the application demands. Documented in [vela-d3-integration.md §"Positioning against the rest of the Vela stack"](./vela-d3-integration.md#positioning-against-the-rest-of-the-vela-stack).
- **The `dataset` and `visualization` WIT interfaces are new stable contracts.** Land them early (Phase-1 candidate: `visualization` first, `dataset` second) so downstream renderers + data sources can build against them.
- **The Styling IR's role catalog gains chart-palette roles.** Categorical / sequential / diverging / axis-line / grid — added via D-011's "How to add a role" process. Not part of THIS decision's landing; a follow-up role catalog PR. *(shipped 2026-08-08 — five roles landed under a new "Chart palette" category in [`docs/styling-ir/roles.md`](./styling-ir/roles.md#chart-palette); the Rust IR mirror gains a `ChartPalette` `RoleFamily`; the three reference themes gain concrete values sourced from ColorBrewer Set2 / viridis / RdBu / Okabe-Ito palettes; the `<vela-chart>` reference renderer's `attachTheme`/`attachPalette` methods resolve mark fills + axis strokes from these roles with the fallback to a hard-coded D3 default palette preserved.)*
- **[D-011](#d-011)'s multi-backend pattern applies.** D3 is one renderer of the visualization IR; canvas / SVG / WebGL / static PNG / terminal box-drawing are peer backends. Analogous to CSS / native / terminal / SSR / PDF for the Styling IR.
- **[D-014](#d-014)'s tier ladder gains a visualization branch.** Ordinary D3 usage stays at the "no Vela involvement" tier; a single `vela.derive` on a chart's data source moves to the tier-1 progressive-reactivity level; a portable visualization component sits at the tier-3 "full Vela component" level. Consumers pick.
- **[D-015](#d-015) authority applies uniformly.** Idea #5's bidirectional controls only expose commands the current principal has authority to invoke. The visualization renders the placement-move handle IFF the principal has `placement.move:instance-id`. No UI-level permission checks; the authority machinery decides at the same boundary as any other action.

### Consequences for what's already built

- No existing code changes as part of THIS decision. Land the `visualization` + `dataset` WIT interfaces + one reference `<vela-chart>` component in their own PRs.
- **Phase-2 (2026-08-07):** the `dataset` WIT interface + DuckDB reference land as sibling PRs, extending the `<vela-chart>` element from static-dataset to live-query. `wasmos:dataset@0.1.0/dataset` ships under `wit/deps/wasmos-dataset/` (with a cross-package `use` of `wasmos:viz/visualization@0.1.0`); the Rust reference lives in `crates/wasmos-dataset-duckdb` (poll+diff subscription against an in-memory / file-backed DuckDB instance); `@wasmos/dataset` (`packages/dataset/`) exposes the JS-side `Dataset` interface plus a `subscribeToChart(dataset, query, chart)` helper; the vela-chart example gains a "Live query" mode toggle. DBSP-native delta subscription, ~~richer parameter types (arrays, structs, blobs)~~ (shipped 2026-08-07 Phase-3 — list / blob / decimal; structs remain deferred), ~~named bind parameters~~ (shipped 2026-08-07 Phase-3), and cross-source federation remain Phase-3.
- **Phase-3 visualization IR (2026-08-08):** the declarative source / marks / interactions / style shape per D-018 §Follows-from's Phase-3 candidate lands as a sibling to `wasmos-styling-ir`. New crate `crates/wasmos-viz-ir/` ships parser + validator + compiler (46 unit + 9 integration + 1 doc tests); new package `packages/visualization-ir/` ships the pure-JS mirror consumed by the browser or the `vela-viz-ir` CLI (36 vitest tests); the shipped `<vela-chart>` gains `setVisualization(compiled)` accepting the IR-compiled shape verbatim (visualization suite grows from 33 to 38 tests); `examples/vela-viz-ir/` demonstrates the end-to-end pipeline against a hard-coded `.viz` source. Chart-palette roles are the ONLY colour surface (hex literals rejected at parse); mark vocabulary is `bar / line / scatter / area / point / arc`; interactions are intent-shaped (`hover: highlight-mark`, `click: emit-selection`, `brush: emit-selection`). The DBSP-native delta subscription half of the Phase-3 candidate remains upstream-blocked on the wasm-continuity + DBSP integration. Grammar + marks catalog + roles pointer live at [`docs/viz-ir/`](./viz-ir/). **Gains a `dashboard { ... }` container 2026-08-08** — the Phase-3 analytics-dashboard rewrite's row-3 enabler landing (see [`docs/vela-phase-3-analytics-dashboard.md`](./vela-phase-3-analytics-dashboard.md)). The container composes multiple visualizations with shared filter cells + compile-time selection linking + policy-shape `require role in (...)` clauses that mirror the D-017 authorization-record shape. New AST nodes (`Dashboard` / `Panel` / `Filter` / `RequireRole` / `SelectionLink` / `DashboardImport`); new `parse_top_level` / `parseTopLevel` entry (the legacy `parse` remains backward compatible — a viz-only `.viz` file compiles byte-identically); new `compile_dashboard` / `compileDashboard` compiler consuming a caller-supplied `DashboardResolver` that maps ref names to compiled visualization shapes; new `CompiledDashboard` manifest a runtime consumes (the `@vela/dashboard` runtime is landing sequence row 4, not shipped here). Rust suite grows 56 → 101 tests (88 unit + 12 integration + 1 doc); JS suite grows 36 → 67 vitest tests; the `vela-viz-ir` CLI auto-discovers sibling `.viz` files in the dashboard file's directory to populate the resolver. Docs: new [`docs/viz-ir/dashboards.md`](./viz-ir/dashboards.md); [`docs/viz-ir/grammar.md`](./viz-ir/grammar.md) extended with the dashboard production. No new WIT — the container lives at the IR layer and lowers to coordinated `wasmos:viz/visualization`-shape calls.
- **Phase-3 parameter shape (2026-08-07):** `wasmos:dataset` WIT gains a `query-params` variant (`positional(list<parameter-value>) | named(list<named-parameter>)`) so a query binds by position OR by name — mixing is rejected at the type layer. `parameter-value` gains `list-value(list<scalar-parameter>)`, `blob-value(list<u8>)`, and `decimal-value(decimal-payload)`; the sibling `wasmos:viz/visualization#cell` gains the same trio (with `scalar-cell` for list elements — WIT self-recursion is rejected by wit-parser, so nested lists remain deferred to Phase-4). The DuckDB reference marshals every new shape on both send (parameter binding — with a placeholder-aware SQL rewrite for list parameters since DuckDB's Rust driver rejects `Value::List` binds directly) and receive (result-row lifting), and the `@wasmos/dataset` JS + mock provider mirror the wire. Test count: `wasmos-dataset-duckdb` grows from 8 to 21 tests, `@wasmos/dataset` grows from 14 to 22.
- **`@vela/dashboard` runtime shipped 2026-08-08.** Row 4 of the Phase-3 analytics-dashboard rewrite (see [`docs/vela-phase-3-analytics-dashboard.md`](./vela-phase-3-analytics-dashboard.md) §Landing sequence). `packages/dashboard/` — new `@vela/dashboard` package — consumes the `CompiledDashboard` manifest that the row-3 landing produced and drives a live dashboard: one `<vela-chart>` per visible panel, one shared filter cell per compiled `CompiledFilter`, one-way selection linking per `CompiledSelectionEdge` (`sel_<source>` threaded into the target panel's dataset resolve params), role gates evaluating `CompiledAuthorization` records against the caller-supplied `AuthRuntime` with the same D-017 caveat AND-of-caveats + primary-role convention `@vela/auth-reactive`'s `roleCell` uses. `DatasetProvider` is caller-supplied — no direct DuckDB / wasm dep in this package (a consumer plugs in DuckDB, DBSP, a mock, or a remote query router). `@vela/auth-reactive` + `@vela/router` are OPTIONAL peer deps — a page that only wants routing-free / auth-free dashboards never pulls them into its bundle graph. Role-gated panels are ABSENT from the DOM when hidden (not `display: none`) so devtools can't reveal a panel's structure to a caller lacking the role. Per-panel error isolation — a `datasetProvider.resolve` throwing for one panel does NOT tear down siblings; the panel's `error()` reports it, `subscribeError` fires the flip. Optional `installRouterSync(handle, router)` at `@vela/dashboard/router-sync` bidirectionally syncs filter cells with URL query params (debounced writes coalesce a burst into one `navigate({ replace: true })`; hydrate on install + on every route change; unrelated query keys preserved; opt-in `keyPrefix` + `filters` allow-list). `renderFilterSelects(container, handle)` at `@vela/dashboard/filter-block` is the optional vanilla `<select>` chrome for the compiled filter list. `handle.dispose()` fully tears down — every DOM element removed, every dataset subscription closed, every cell listener dropped, every debounced router-sync writer cancelled. 62 vitest cases across four files (auth-gate: 10 pure-predicate; host: 33 mount / filter / data / selection / role gates / errors / disposal; filter-block: 7 chrome; router-sync: 12 hydrate / write / read / round-trip). Baselines untouched (`@wasmos/visualization` 38, `@wasmos/dataset` 41, `@wasmos/visualization-ir` 67).
- **Phase-3 analytics-dashboard first-rewrite runnable end-to-end 2026-08-08.** All five landing rows of the Phase-3 analytics-dashboard rewrite (see [`docs/vela-phase-3-analytics-dashboard.md`](./vela-phase-3-analytics-dashboard.md) §Landing sequence) shipped: dataset write side (row 1) + `@vela/router` (row 2) + visualization-IR `dashboard { ... }` container (row 3) + `@vela/dashboard` runtime (row 4) + `examples/vela-dashboard/` end-to-end demo (row 5). The demo package `@wasmos/example-vela-dashboard` — a Vite dev server on `:5312` mounting `@vela/dashboard` over four compiled `.viz` panels + one `.dashboard.viz` composed manifest — is the runnable proof the four prior enabler + runtime landings compose into a real application. Four of the plan doc's five success criteria pass end-to-end (golden-path Playwright spec, one-`.viz`-per-panel authoring, ≤75 KB gzipped shell budget met at ~33 KB, tier ladder exercised except for SSR); the SSR criterion (`curl … → SSR HTML`) is a documented follow-up as the Vite dev server is client-render only. Data provider is (b) per the plan — a JS-executed mock over hand-authored seed rows; a `duckdb-wasm` swap-in satisfies the same `DatasetProvider` interface with zero runtime change. Identity is a fake in-page runtime satisfying the `@vela/auth-reactive` `AuthRuntime` contract; three hardcoded users (alice/engineer, bob/manager, carol/admin) exercise dashboard-scope + per-panel role gates. Spec ships ready-for-CI — local `pnpm exec playwright test` OOMs in the same `exit 137` shape D-019 JSPI hit; direct `chromium.launch()` probing confirms every asserted flow works. **Follow-up 2026-08-09:** the deferred `duckdb-wasm` swap-in landed as `@wasmos/dataset-duckdb-wasm` — a full DuckDB engine compiled to a Worker-hosted wasm module. First Phase-3 demo to load wasm at runtime; the swap was one line in `src/main.mjs` plus a supporting `sqlSeed` builder — the dashboard shell, filter cells, selection linking, policy gates, and router-sync are completely unaware which provider is under the hood. Proves the WIT-typed swap-without-consumer-change claim in practice.
- **Phase-3 kanban rewrite runnable end-to-end 2026-08-08.** The second Phase-3 rewrite (see [`docs/vela-phase-3-kanban.md`](./vela-phase-3-kanban.md)) shipped — `examples/vela-kanban/` mounts a small drag-drop board that persists card moves through the write-side dataset landing below. It's the first-in-practice consumer of `dataset.apply({ table: "cards", op: { tag: "update", ... } })`; the demo's mock provider wraps that surface with a `BroadcastChannel("wasmos-kanban-sync")` fan-out so peer tabs replay each `ApplySpec` locally — reads and cross-tab writes travel the same subscribe channel, exercising the "writes and poll-observed changes are indistinguishable at the subscription layer" invariant this decision's write side commits to. Policy is authored in `examples/vela-kanban/policy/kanban.policy` (source of truth) and hard-coded in JS pending a JS-side `wasmos-policy` runtime; per-column drop rule (`allow card.move(card) if action.target_column != "in-review" or principal.role == "admin"`) noted under D-017 §Consequences.
- **Phase-3 chat rewrite runnable end-to-end 2026-08-08.** The third Phase-3 rewrite (see [`docs/vela-phase-3-chat.md`](./vela-phase-3-chat.md)) shipped — `examples/vela-chat/` mounts a small Slack-shaped chat surface with channel list, message stream, compose, presence sidebar, and typing indicator. Second in-application consumer of the write-side apply verbs (kanban being the first), exercising `insert` (message send) + `upsert` (presence heartbeat + typing indicator) across five write-touched tables. Same BroadcastChannel fan-out pattern kanban established, keyed on `wasmos-chat-sync`. Highest per-second write density of the three Phase-3 rewrites so far — every user action (send, keystroke, heartbeat tick) fans a delta through the subscribe channel to every open tab. Policy is authored in `examples/vela-chat/policy/chat.policy` (source of truth) and hard-coded in JS pending a JS-side `wasmos-policy` runtime; membership-based send rule (`allow message.send(message) if action.target_channel in principal.channel_memberships`) implicitly handles the admin-only channel gate through membership. Both D-014 Phase-2 extensions (cross-document sync + `eventCell` delegated inputs) run in production shape end-to-end — noted under D-014 §Consequences.
- **Phase-3 GitHub-viewer rewrite (read-only) runnable end-to-end 2026-08-09.** The fourth Phase-3 rewrite (see [`docs/vela-phase-3-github-viewer.md`](./vela-phase-3-github-viewer.md)) shipped — `examples/vela-github-viewer/` mounts a read-only GitHub-shaped viewer: repo list, file tree + README preview, syntax-highlighted file view, unified-diff commit view (with word-diff), issue thread views. First in-application composition of both the 2026-08-08 `wasmos:blob-store` landing AND the 2026-08-09 `@vela/code-render` landing — the file bytes live in a seeded `createInMemoryBlobStore()` keyed by `tree_entries.blob_key`, the file / diff / Markdown-fence views all route through `@vela/code-render`'s `highlight()` + `diff()`. Read-only demo — the `apply` write side is not exercised (kanban + chat proved that shape). Eight-table subscribe surface (`users`, `repos`, `refs`, `commits`, `tree_entries`, `issues`, `issue_comments`, `repo_collaborators`) is the widest read-only Phase-3 landing so far. Policy is authored in `examples/vela-github-viewer/policy/github-viewer.policy` (source of truth) and hard-coded in JS pending a JS-side `wasmos-policy` runtime; private-repo visibility rule (`allow repo.read(repo) if action.target_visibility == "public" or action.target_repo in principal.collaborator_repos`, applied transitively to `file.read` / `commit.read` / `issue.read`) noted under D-017 §Consequences. Deliberate 404-shape empty state on denied access — the demo prevents URL-based private-repo enumeration by conflating not-found with unauthorized, matching GitHub's real behavior. Write-side (issue comment posting, PR review comments) deferred until the rich-text editor lands with the Notion / Linear rewrite; the `issue_comments` table already exists in the dataset — the swap is a mechanical extension.
- **Phase-3 write side landed 2026-08-08.** The `wasmos:dataset@0.1.0/dataset` interface gains a single `apply(spec: apply-spec) -> result<apply-result, dataset-error>` verb + a `variant apply-op { insert | upsert | update | delete }` under a target `apply-spec.table: string`. `apply-result { affected-rows: u64, delta: delta }` carries the DBSP-shaped delta a subscriber against the target table would observe from the mutation. `dataset-error` gains three arms — `write-conflict` (unique / PK refusal), `write-forbidden` (for a policy-aware wrapping provider to propagate a D-016 / D-017 denial verbatim; the DuckDB reference does NOT itself emit), and `unknown-table` (only from `apply` — reads land in parse / execution-error). `crates/wasmos-dataset-duckdb` grows a per-subscription registry + a shared `write_guard: tokio::sync::Mutex<()>` so both the per-sub poll loop and the top-level `apply` fan-out serialize their snapshot / (mutate) / diff / update / send cycle — this preserves the D-018 invariant that **deltas emitted by writes are indistinguishable from deltas discovered by polling** (subscribers see one code path). SQL builders per verb: `INSERT INTO {t} VALUES (?, ...), ...`; `... ON CONFLICT ({key}) DO UPDATE SET col = EXCLUDED.col, ...` (degenerates to `DO NOTHING` when every column is a key column); `UPDATE {t} SET col = ? [WHERE ...]`; `DELETE FROM {t} [WHERE ...]`. Empty WHERE = touches every row (matches the WIT docstring). `@wasmos/dataset` gains `Dataset.apply(spec)` on the low-level interface plus ergonomic wrappers `insert` / `upsert` / `update` / `deleteRows` (renamed to sidestep the ES-module reserved-word collision — WIT / Rust verb stays `delete`). The mock provider (`createMockDataset({ tableName?: string })`) implements the same four verbs in-memory and fans deltas through the same subscribe channel. No new WIT package (`wasmos:dataset@0.1.0` unchanged); no transactions (one `apply` call = one atomic mutation; multi-call grouping lands later); no authorization at this layer (D-016 / D-017 policy DSL owns write authz at the route boundary above). Test counts: `wasmos-dataset-duckdb` grows from 21 to 45 tests (24 new covering the four verbs + error paths + delta fan-out invariant); `@wasmos/dataset` grows from 22 to 41 (19 new).
- **`wasmos:blob-store` WIT + in-memory reference shipped 2026-08-08** as ORTHOGONAL shared infrastructure — not itself a D-018 sub-landing, but noted here since it's the peer of `wasmos:dataset` for binary payloads and appears in every enumeration of the WasmOS core WIT interfaces. Six-verb key-addressable byte store (`put` / `put-strict` / `get` / `head` / `delete` / `list-blobs`, surfaced as `list` in the JS + Rust wrappers) landing as unblock-work for the later Phase-3 rewrites called out in [`docs/vela-strategy.md §3` Examples 3-5](./vela-strategy.md) (Notion / CMS / GitHub-viewer), each of which needs somewhere to put the binaries (embedded images + PDFs, uploaded files + media, PR attachments) that `wasmos:dataset`'s row-shape was not designed for. Does NOT compose with the shipped visualization / dataset story unless a future demo wires it — this landing ships infrastructure, not a new visualization or dashboard shape. `wit/deps/wasmos-blob-store/blob-store.wit` + top-level `wit/blob-store.wit` sibling world + `crates/wasmos-blob-store/` in-memory reference (`InMemoryBlobStore` — 29 tests) + `@wasmos/blob-store` JS package (`createInMemoryBlobStore` — 29 vitest cases). Follow-up crates: filesystem-backed provider, S3-shaped provider (`s3` / `r2` / `gcs`), policy-wrapping provider integrated with D-016 / D-017. See [`PLAN.md §14.9`](../PLAN.md).
- **`@vela/rich-text` shipped 2026-08-09** as row A2 of the block-based rich-text editor plan ([`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md)), the immediate follow-up to the row A1 `wasmos:rich-text-doc` landing (below). `packages/rich-text/` wraps Lexical's vanilla core (`lexical@^0.24` + `@lexical/rich-text` + `@lexical/list` + `@lexical/code` + `@lexical/markdown` + `@lexical/utils` + `@lexical/link`) with the Vela block registry (paragraph / heading h1-h4 / bullet+ordered+check list / quote / native code / display-first Vela code block via `@vela/code-render` `highlight()` / image via `@wasmos/blob-store` / structured embed / Notion-style callout / horizontal rule), reactive bridge (`editor.stateCell()` returns a `@vela/reactive` `ReadonlyCell<SerializedEditorState>`), and doc-persistence adapter (`bindToDocument(editor, doc, { debounceMs: 500 })` — debounce lives at this layer per plan-doc §Design calls). Every plan-doc §Design call landed as designed: `.lexical` escape hatch exposed with a "locks callers to Lexical's API" caveat in the README; auto-save debounce is a `bindToDocument` option (not an editor setting); image blocks carry the blob-store key as a data attribute + accept an optional `initialDataUrl` for the first paint (not serialized); Phase A cross-tab conflicts are last-writer-wins (optimistic-concurrency `expected_version` mismatch → reload + retry once). Editor DOM stays JS-side — no new WIT (mirrors the `@vela/code-render` split). 70 vitest cases across `src/editor.test.ts` (18) + `src/nodes.test.ts` (39) + `src/doc-adapter.test.ts` (13) + `src/serialization.test.ts` (11). New `examples/vela-rich-text-demo/` (`@wasmos/example-vela-rich-text-demo`) worked example on `:5318` — full-page editor + live sidebar rendering the reactive `stateCell()` JSON. Bundle: 388 KB main / ~122 KB gzipped (Lexical core + all plugins + `@vela/rich-text` + Shiki base), slightly over the plan-doc's <=100 KB gzipped target for success criterion #5; the tail is Shiki's base and dropping under budget is a dynamic-import follow-up. Row A2 completes Phase A's editor half; the remaining Phase A row (A3 CMS Phase-3 rewrite) requires only A1 + A2 (this landing) — Phase B collab (rows B1 + B2) proceeds in parallel and depends only on A1. See [`PLAN.md §14.13`](../PLAN.md).
- **Phase-3 analytics-dashboard SSR + notifications follow-ups shipped 2026-08-09.** Two combined follow-ups on `examples/vela-dashboard/`. **(A) Notifications wiring** — the mechanical follow-up called out on the `wasmos:notifications` shipped-note below (`dashboard panel alerts` was the exemplar use-case for the notifications shape); the Error-rate panel's live rows are teed into an in-page `createInMemoryNotifications` store, and a maximum-per-service-hourly-rate threshold crossing (default 5% — configurable) posts a `warning`-severity broadcast; a header badge shows the unread count via `@wasmos/notifications/reactive-adapter`'s `unreadCountCell`; debounce via `hasFired` flag + 60 s cooldown; cross-tab sync via `enableCrossTab: true`. First Phase-3 demo integrating the notifications store. The `wrapDatasetProviderWithSniff` proxy identifies the Error-rate query by its `avg(CAST(value_bool AS INT))` SQL fragment and tees rows off into the alert evaluator — every other panel's subscription passes through untouched. Bundle-size delta: shell 44.11 KB → 47.46 KB gzipped (+3.35 KB); duckdb chunk untouched. **(B) SSR** — `src/ssr.mjs` Node ESM entry + Vite `configureServer` middleware close plan-doc success criterion #2; see D-008 §Consequences for the SSR-specific landing details. `docs/vela-phase-3-analytics-dashboard.md`'s "status against criteria" section flipped #2 to PASS and updated #5's "tier ladder" bullet to note SSR is exercised. Neither half touches Rust or WIT — both are pure JS follow-ups on the existing dashboard demo. 19 new vitest cases across the two files (9 for `panel-alerts.mjs` + 10 for `ssr.mjs`). See [`PLAN.md §14.20`](../PLAN.md).
- **`wasmos:notifications` WIT + in-memory reference shipped 2026-08-09** as ORTHOGONAL Standard Library infrastructure — not itself a D-018 sub-landing, but noted here alongside the sibling `wasmos:log` / `wasmos:blob-store` / `wasmos:rich-text-doc` shapes because it's the last Standard Library component from [`docs/vela-strategy.md §2`](./vela-strategy.md) and appears in every enumeration of the WasmOS core WIT interfaces. Six-verb notification surface (`post` / `mark-read` / `mark-all-read` / `list-notifications` / `delete-notification` / `subscribe`, with `list-notifications` + `delete-notification` sidestepping WIT reserved keywords the same way `list-blobs` + `list-documents` did) landing as one shared abstraction for the "toast" / "activity feed" surface every Vela demo has spun bespoke to date (dashboard panel alerts, CMS publish events, chat mentions, kanban card-moved pings). Same "no authz at this layer" split as `wasmos:dataset`'s write side + `wasmos:blob-store` + `wasmos:rich-text-doc` — `NotificationError::PermissionDenied` exists for wrapping providers integrated with D-016 / D-017 policy to propagate denials verbatim; the reference does NOT itself emit. Broadcast (`target-principal: none`) fans to every subscriber; directed posts fan only to the matching principal. Delete is idempotent (diverges from `wasmos:blob-store`'s `delete` on purpose — matches `dataset.apply(delete WHERE)` semantics). Read state is per-notification-record for v0.1 (a broadcast marked read by one recipient is also read by every other; documented on the WIT — a v0.2 revision could carry per-recipient read state). `wit/deps/wasmos-notifications/notifications.wit` + top-level `wit/notifications.wit` sibling world + `crates/wasmos-notifications/` in-memory reference (`InMemoryNotifications` — 36 integration tests) + `@wasmos/notifications` JS package (`createInMemoryNotifications` + optional `@wasmos/notifications/reactive-adapter` bridging `notificationCell` / `unreadCountCell` onto `@vela/reactive` — 55 vitest cases) + `examples/notifications-demo/` (`@wasmos/example-notifications-demo`) worked example on `:5321` (8.76 KB min / 3.29 KB gzipped). Cross-tab fan-out via BroadcastChannel is opt-in on the JS side (`enableCrossTab: true`); cross-node push transport is a follow-up landing per the WasmOS transport story. Follow-up crates: dataset-backed provider (`wasmos-notifications-dataset` — notifications live as rows in a `notifications` table on top of `wasmos-dataset-duckdb`), policy-wrapping provider integrated with D-016 / D-017, WebSocket / SSE / WebTransport push transport. See [`PLAN.md §14.17`](../PLAN.md). **Four Phase-3 demos wired 2026-08-09** — the shipped-note's "each consume `@wasmos/notifications` when they wire in" follow-up landed for dashboard (per (A) above), CMS (broadcast on publish), chat (directed per `@mention`), and kanban (directed to card assignee, self-move filtered). Per-demo `createInMemoryNotifications({ enableCrossTab: true, channelName: "wasmos-vela-<demo>-notifications" })` store + header bell + unread-count badge + notifications dropdown; the reactive-adapter's `unreadCountCell` + `notificationCell` power the badge count + open-panel refresh. Bundle deltas: dashboard +3.35 KB, CMS +2.4 KB, chat +2.7 KB, kanban +2.7 KB (all gzipped). See [`PLAN.md §14.18.1`](../PLAN.md) + [`PLAN.md §14.20`](../PLAN.md) for the deltas.
- **`wasmos:rich-text-doc` WIT + DuckDB-dataset-backed reference shipped 2026-08-09** as row A1 of the block-based rich-text editor plan ([`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md)) that unblocks the CMS Phase-3 rewrite (row A3) and the multi-user Notion Phase-3 rewrite (rows B1 + B2). Architecturally a peer of `wasmos:dataset` / `wasmos:blob-store` / `wasmos:viz` — a document persistence provider whose backing store is opaque to the caller and whose Phase A reference COMPOSES on top of the shipped `wasmos-dataset-duckdb` (documents live as rows in a `rich_text_documents` DuckDB table; writes flow through `Dataset::apply`; reads flow through `Dataset::query`; schema DDL through `DuckDbDataset::execute_batch`). This is the plan doc [`docs/vela-rich-text-editor.md`]'s A1 row — NOT a new decision (the rich-text editor plan is a scoping document, not a decision that needs its own D-slot), just a new landing on top of the WIT-portable-ABI split D-018 already codified. Two-resource interface (`document` + `subscription`) plus three store-level verbs (`list-documents` — `list-documents` mirrors the blob-store `list-blobs` precedent since `list` is a WIT reserved keyword — plus `create-document` and `delete-document`). Optimistic concurrency via `expected-version` (`none` = force update; `some(v)` = CAS against current version). Patches are opaque `list<u8>` at the WIT layer — Phase A carries Lexical `SerializedEditorState` deltas; a Phase B CRDT-backed provider (row B1) carries Yjs update bytes over the same wire without a WIT bump. `wit/deps/wasmos-rich-text-doc/rich-text-doc.wit` + top-level `wit/rich-text-doc.wit` sibling world + `crates/wasmos-rich-text-doc/` reference (`DatasetBackedStore` implementing the `RichTextDoc` trait — 31 integration tests) + `@wasmos/rich-text-doc` JS package (`createInMemoryDocumentStore` + `subscribeWithCallbacks` — 39 vitest cases). Same "no authz at this layer" split as `wasmos:dataset`'s write side + `wasmos:blob-store` — `DocError::PermissionDenied` exists for wrapping providers integrated with D-016 / D-017 policy to propagate denials verbatim; the reference does NOT itself emit. Follow-up landings: `@vela/rich-text` (row A2, Lexical wrapper) — depends only on A1; Yjs CRDT-collaborative provider (row B1) — depends only on A1; CMS Phase-3 rewrite (row A3) — depends on A1 + A2; Notion Phase-3 rewrite (row B2) — depends on A1 + A2 + B1. See [`PLAN.md §14.11`](../PLAN.md).
- The [vela-d3-integration.md](./vela-d3-integration.md) outline is the load-bearing spec for the split. Any implementation PR names D-018 and the specific idea # it implements in the PR body.
- [Fieldbook](https://github.com/tegmentum/fieldbook) intersection documented in the outline (§"The Fieldbook connection") — notebooks + visualizations + selection compose into executable analytical documents. Not shipped as part of D-018; a separate cross-repo landing.

### Follows-from

- **Phase-1 delivery candidate: `visualization` WIT + `<vela-chart>` reference component.** The MVP is: `set-data` + `apply-delta` + `set-selection` + `resize` on the WIT side; a bar/line/scatter D3 renderer consuming a static table; a `selection` relation the renderer writes to on brush/click. Roadmap entry to add to PLAN.md alongside the Styling IR Phase-3 scope in §14.3.
- **Phase-2 candidate: `dataset` WIT interface + DuckDB reference.** Moves query execution out of JavaScript per idea #2. Downstream: the visualization can subscribe to a live SQL query.
- **Phase-3 candidate: DBSP delta subscription + visualization IR.** Formalizes the enter/update/exit correspondence per idea #3 and ships the declarative source/marks/interactions/style shape per idea #10. *(visualization IR shipped 2026-08-08 — `crates/wasmos-viz-ir/` parser + validator + compiler, `packages/visualization-ir/` JS mirror + `vela-viz-ir` CLI, `<vela-chart>.setVisualization(compiled)` accepts the IR-compiled shape as an alternative surface to the programmatic API, `examples/vela-viz-ir/` end-to-end demo, `docs/viz-ir/` grammar + marks catalog + roles pointer; DBSP-native delta subscription half remains — upstream-blocked on the wasm-continuity + DBSP integration.)*
- **Phase-4 candidate: WasmOS observability shell.** The full "live projection of the operating system model" per idea #4. Consumes every previous tier plus WasmOS's introspection surface (not yet designed at the WasmOS side).
- **Chart-palette roles are a D-011 process, not a D-018 sub-decision.** categorical / sequential / diverging / axis-line / chart-grid land via `docs/styling-ir/roles.md`'s "How to add a role" process — one role catalog PR referencing D-018's chart-palette requirement. *(shipped 2026-08-08 — see D-011 §Consequences for the landing details.)*
- **The visualization IR is D-011-shaped, not policy-DSL-shaped.** D-017 is the reserved slot for the authorization DSL (D-016); the visualization IR is its own sibling decision when it ships, probably D-020 or later (D-019 was taken by the JS-host-components decision). Do not conflate.

---

## D-019 — JavaScript host components as first-class WIT implementations

**Status:** accepted, 2026-08-07
**Affects:** [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md)
**Depends on:** [D-001](#d-001), [D-002](#d-002), [D-013](#d-013), [D-014](#d-014), [D-015](#d-015), [D-016](#d-016)

### Decision

**WIT is the contract; WebAssembly is one implementation strategy among several.** A JavaScript developer targeting the browser SHOULD be able to write a Vela extension that implements a WIT world and register it against WasmOS's component registry without compiling their JavaScript through `componentize-js` (Mohabi) into a `.wasm` component that ships an embedded JavaScript runtime. The extension runs directly in the browser's ambient JavaScript engine (V8 / SpiderMonkey / JavaScriptCore) — no nested JS VM.

Concretely, five properties bind implementation:

1. **The component registry is polymorphic.** WasmOS's internal registration surface accepts `ComponentImplementation::{Wasm, Host, Remote}` — a Wasm binary, a native host implementation (Rust, TypeScript, JavaScript), or a remote transport adapter. All three satisfy the same WIT world; resolution is WIT-driven, not implementation-driven. A consumer that requires `wasmos:storage/store@1` doesn't know or care which variant provides it.
2. **JavaScript host components use generated bindings.** The same generator that produces canonical-ABI glue for Wasm callers produces a JavaScript-side adapter that (a) validates the JS module's shape against the WIT world, (b) normalizes values (string / list / record / result / resource-handle lifting + lowering), (c) injects capabilities as import objects rather than ambient browser globals, and (d) surfaces the same errors a Wasm implementation would surface for shape mismatches. The generator is `gen-protocol`-adjacent; the same WIT source drives both paths.
3. **Three deployment modes, one programming model.** Extension authors pick a deployment mode independent of the source language:
   - **trusted-realm** — direct in-realm invocation. Fastest path. Appropriate for first-party extensions the application already trusts (same trust boundary as any imported JS module).
   - **worker-isolated** — extension runs in a `Worker`; capability calls cross a `postMessage` boundary via the generated WIT dispatcher. No DOM access, no direct application-object access, terminable, CPU-observable. The default for marketplace / third-party extensions.
   - **portable-wasm** — JS source flows through `componentize-js` (Mohabi) into an actual `.wasm` component with a bundled JS engine. Pays the embedded-runtime cost. Appropriate when the same extension must ALSO run under Wasmtime / WAMR / Nanos / a non-browser WasmOS host.
   Isolation is deployment policy, not a source-language change. The manifest carries `"isolation": "trusted-realm" | "worker" | "portable-wasm"`; the loader picks the adapter.
4. **Async is modeled at the WIT layer, not through a browser-specific escape hatch.** Browser-facing capabilities that are asynchronous (fetch, IndexedDB, file pickers, storage APIs) are declared as async WIT surfaces (`resource request { send: func() -> future<response>; }`) or lowered to explicit future/pollable resources. JSPI is an *ergonomic optimization* where the browser supports it — the stable contract does not depend on it. A native WasmOS host maps the same interface onto its own async executor.
5. **Layering rule: JS extends via public contracts; Rust/C is required for machinery below the WIT boundary.** JavaScript extensions can implement WIT interfaces, compose components, access granted capabilities, provide services, and build UI + application logic. Systems languages are required only when implementing or modifying runtime / scheduler / memory / transport / kernel internals — the layer whose correctness, isolation, or performance depends on direct control over memory and execution. This is not exclusion; it is the analogue of the Linux distinction between "application that uses sockets" and "code that changes the TCP stack."

### The sandbox framing

For **first-party** JavaScript running in the browser, WebAssembly's sandbox is not the primary benefit — the browser's own security model (Same-Origin Policy, CSP, CORS, permission prompts, site isolation) already enforces the top-level boundary, and both JS and Wasm ultimately execute inside it. If your JavaScript can call `fetch`, `localStorage`, and `document.querySelector`, a Wasm module you compose with those imports can effectively do the same. The framing therefore is:

> **Wasm adds an additional sandbox. JavaScript behaves exactly as it normally does in the browser.**

Not: "JavaScript doesn't get the sandbox." A JS-implemented Vela extension is not less safe than the JavaScript already running in the browser page it participates in — it is exactly the same trust model. The developer opts into Wasm's additional isolation properties (stronger capability isolation, no ambient authority, portability across hosts) when their application's requirements warrant it, not on day one.

For **third-party / marketplace** JavaScript, the story is different — a malicious or buggy plugin loaded into the application's realm can monkey-patch globals, inspect objects, modify prototypes, and reach any ambient browser API. This is the case where worker-isolation OR portable-wasm becomes the right default. The WIT capability model does the heavy lifting even before the isolation choice: a JavaScript extension programmed against generated capability imports never sees `window` / `document` / `fetch` / `navigator` as ambient globals; it sees only what the WIT world imports (`storage` / `logger` / `database` / `http` / `scheduler`).

### Closed alternatives

- **"Every JavaScript extension must go through `componentize-js` and ship as a `.wasm` component."** Rejected. Embedding a JavaScript engine inside a WebAssembly module that will be evaluated by the browser's own JavaScript engine is a nested-VM performance and download-size tax paid for no benefit in the browser-only deployment case. Portability under a non-browser host is a legitimate reason to pay it; browser-only extensions have no such reason.
- **"Only Rust / systems languages can implement WIT interfaces; JavaScript participates only as a consumer."** Rejected. WIT is a language-neutral contract; asserting a language monopoly on the implementation side breaks that neutrality and shuts JavaScript developers out of extending the platform through its own architectural surface. The layering rule (§Decision property 5) already places the correct floor: below the WIT boundary, systems languages are required; at and above it, WIT is the contract and any language that binds to it participates.
- **"Ship both modes, but present the Wasm mode as the 'safe' one and the direct JS mode as unsafe."** Rejected as messaging. The direct-JS mode is exactly as safe as ordinary browser JavaScript — no more, no less. Presenting it as "unsafe" implies that opting into it degrades the security posture of an application that would otherwise have used browser JS anyway; that framing is false. The honest framing is "Wasm adds a sandbox on top of what the browser already provides."
- **"Require JSPI for all async browser bindings."** Rejected. JSPI is not universally shipped across engines the same way; making it a hard requirement narrows the deployment surface and couples the extension programming model to a specific browser integration facility. Async WIT surfaces are the stable representation; JSPI is an optimization that the adapter uses when available.

### Consequences

- **A new `wasmos-extension.json` manifest shape is added.** Fields: `name`, `world` (fully-qualified WIT world), `entrypoint`, `target` (`browser-js` / `wasm` / etc), `isolation` (`trusted-realm` / `worker` / `portable-wasm`), `capabilities.required` (list of WIT interfaces the extension needs granted). The loader consumes the manifest and picks the appropriate adapter.
- **`gen-protocol` gains a JavaScript-host-component target.** Alongside the existing canonical-ABI + WIT-generated-JS-bindings paths, a new path emits (a) TypeScript declarations for the developer, (b) a JS→WIT adapter that validates shape + normalizes values, (c) a canonical-ABI shim that lets a Wasm caller invoke the JS implementation transparently.
- **The Vela loader gains a worker-isolation harness.** A `Worker`-hosted extension runs against a dispatcher that translates `postMessage` frames into WIT calls and vice-versa. Capabilities are proxied through explicit channels; a compromised extension cannot escape the worker to reach the parent realm.
- **The component registry grows a `ComponentImplementation` abstraction.** `enum ComponentImplementation { Wasm(ComponentBinary), Host(HostComponent), Remote(RemoteComponent) }` on the Rust side; the browser-side loader has the same shape. Existing Wasm-only call sites remain unchanged (they instantiate the `Wasm` variant). **Rust-side registry polymorphism shipped 2026-08-08 (speculative — no Rust caller yet needs to route across kinds).** `ComponentImplementation::{Wasm(Arc<Component>), Host(Arc<dyn HostComponent>), Remote(Arc<dyn RemoteComponent>)}` lives in `crates/wasmos-ui-runtime-core/src/component_impl.rs` and mirrors the JS-side union in `packages/host-component/src/types.ts`. `ComponentCache` now stores `Arc<ComponentImplementation>` internally, exposes `register_host` / `register_remote` for pre-registering non-Wasm variants, and gains `resolve` returning the polymorphic value; `get_or_compile` stays byte-identical for existing Wasm consumers (session actor, SSR render actor) and surfaces a clear, variant-named error if a caller has pre-registered a `Host` or `Remote` variant under an ident it later asks for as a compiled `Component`. `UiRuntime::mount` and `SsrRuntime::render` / `render_with_retain` dispatch on the variant — the Wasm arm keeps the exact wasmtime instantiate path from before, the Host / Remote arms return a `RuntimeError::internal` naming the trait's identifier until a Phase-4+ dispatcher lands. `HostValue` (`Null` / `Bool` / `S64` / `F64` / `Str` / `List` / `Record`) + `ComponentError` (`MethodNotFound` / `InvalidArgs` / `Internal` / `Transport`) ship as the trait-invocation value + error surface (no new dependencies — `std::sync::Arc` + trait objects only, no `dyn Any`, no downcasting). 20 new unit tests in `wasmos-ui-runtime-core` (12 in `component_impl` covering kind / interface-id forwarding + echo round-trip + error propagation + `Send + Sync` under `tokio::spawn` + variant accessor helpers; 8 in `component_cache` covering register + resolve for each variant + resolver short-circuit + `get_or_compile` variant-named error path + register overwrite + shared-Arc caching). Every existing test still passes unmodified. **Explicitly out of THIS landing:** running JS in a Rust process (that would be a componentize-js sidecar surfacing as another `Wasm` variant, not a `Host`); a real transport for the `Remote` variant (trait declaration + no-op test-only impl only); teaching the session / render actor to dispatch through the `HostComponent::invoke` surface (the dispatch match arms exist and produce legible errors; Phase-4+ threads them through wasmtime-shaped invocations or a parallel actor).
- **Documentation guidance changes.** Language-choice docs describe the layering rule (§Decision property 5). Extension-authoring tutorials show the direct-JS path FIRST, with `componentize-js` presented as the portability opt-in.

### Consequences for what's already built

- **Nothing existing breaks.** Existing Wasm components (`wasmos-ui-runtime` guests, `wasmos-dataset-duckdb`, the visualization + auth crates) continue to instantiate as `ComponentImplementation::Wasm`; the polymorphism is additive.
- **The `@wasmos/protocol` package gains a new subpath export.** `@wasmos/protocol/host-component` (name TBD at landing time) surfaces the JS-host-component runtime — validators, adapter factories, worker-harness plumbing. Existing subpaths (`@wasmos/protocol` barrel, generated bindings) are unchanged.
- **`@wasmos/dataset` and `@wasmos/visualization` stay as-is.** Neither package's public surface changes; they already speak WIT and would continue to work if a JavaScript-implemented `dataset` provider registered alongside the DuckDB Wasm-implemented one.
- **D-015 auth capability enforcement composes unchanged.** A JS host component's `authorize` calls flow through the same `RuntimeAuth` boundary a Wasm component's calls do; the WIT interface hides the difference.

### Follows-from

- ~~**Phase-1 delivery candidate: minimal browser JS-host-component runtime.** `gen-protocol --target js-host-component` emits validators + adapter for one small WIT world; the Vela loader accepts an extension bundle with a `wasmos-extension.json` manifest; one worked example (a `wasmos:log` implementation registered as a JS host component, invoked from a Wasm consumer). Isolation modes: `trusted-realm` only (Phase-1). PLAN entry lives at `§14.7`.~~ **Shipped 2026-08-07.** The Phase-1 seam turned out to be a runtime library (`@wasmos/host-component`) that consumes existing `@wasmos/protocol`-generated bindings rather than a new `gen-protocol` target — simpler shape, one less codegen path to maintain. Landing: `wit/deps/wasmos-log/log.wit` + `wit/log.wit` (five worlds now regenerated in one pass), `packages/host-component/` (manifest + adapter + loader + registry + `ComponentImplementation` union; 49 vitest tests), `examples/js-host-log/` (worked example — manifest + 30-line JS extension + consumer with headless Node round-trip test; 1 e2e test). Rust-side registry polymorphism stays deferred until Phase-2/3 demands it.
- ~~**Phase-2 candidate: worker-isolation harness.** `isolation: "worker"` becomes selectable in the manifest; the harness proxies WIT calls across `postMessage`. Capability injection through the worker boundary. Marketplace-shaped extensions become deployable.~~ **Shipped 2026-08-07.** Landing: `packages/host-component/src/worker/` (`envelope.ts` + `dispatcher.ts` + `bootstrap.ts` + `proxy.ts` + `index.ts` — wire envelope with type guards, worker-side dispatcher wrapping `createHostAdapter`, bootstrap handshake wrapper, parent-side proxy managing request-id correlation + pending-request table + `WorkerAdapterError`), `packages/host-component/src/loader.ts` (routes on `manifest.isolation` — `trusted-realm` keeps the direct-import path, `worker` constructs the Worker, waits for `ready` handshake, sends `bootstrap` frame, wraps with `createWorkerProxy`; adds `WorkerBootstrapTimeoutError`), `packages/host-component/src/types.ts` (splits the `host` variant into `execution: "trusted-realm" | "worker"` per D-019 §Decision property 3 — worker variant deliberately has no `module` field), `examples/js-host-log/wasmos-extension.worker.json` + `consumer-worker.mjs` + `worker-bootstrap.node.mjs` + `test/consumer-worker.test.mjs` (parallel worker-mode worked example using `node:worker_threads`; 1 e2e test proving four invokes round-trip through a real Node worker thread). Vitest suite grew from 49 to 94 tests (39 new worker-harness tests + 6 new worker-path loader tests, minus 1 obsolete trusted-realm-only isolation-gate test). Cross-worker capability granting (a JS extension in a worker being handed a logger it calls BACK to the parent) was explicitly OUT of THIS wave — followed up 2026-08-07 (see the next bullet). `portable-wasm` still throws `UnsupportedIsolationError`.
- ~~**Cross-worker capability-granting follow-up.** The worker-isolation harness ships the parent-invokes-worker direction; the worker-invokes-parent direction (a JS extension in a worker being handed a capability it calls BACK to the parent through) is a follow-up wave.~~ **Shipped 2026-08-07.** Landing: `wit/deps/wasmos-log/log.wit` + `wit/log.wit` (new `wasmos:log/audit-sink@0.1.0` interface + `log-with-audit` implementer world + top-level `log-audit` consumer world exercising the demo capability), `just gen-protocol` extended to co-generate the new `log-audit` world, `packages/host-component/src/worker/envelope.ts` (new REVERSE-invoke triplet — `WorkerReverseRequest` / `WorkerReverseResponse` with kinds `invoke-parent` / `ok-parent` / `error-parent`; `WorkerBootstrap` gains optional `capabilities: WorkerCapabilityDescriptor[]`; sibling type guards `isWorkerReverseRequest` / `isWorkerReverseResponse` and capability-shape validation on `isWorkerBootstrap`), `packages/host-component/src/worker/dispatcher.ts` (builds a `WorkerCapabilityContext` from the bootstrap descriptors; exposes it to the extension as the `createExtension(context)` factory argument AND as `self.__wasmos_capabilities`; per-dispatcher reverse-invoke pending table with bounded timeout + dispose-time rejection; `reverseInvokeTimeoutMs` + `reverseIdGenerator` options), `packages/host-component/src/worker/context.ts` (new module — `getWorkerCapabilities()` accessor for extensions authored as bare top-level exports), `packages/host-component/src/worker/bootstrap.ts` (forwards `data.capabilities` to `runWorkerDispatcher`), `packages/host-component/src/worker/proxy.ts` (accepts `capabilities: ReadonlyMap<string, HostAdapter>`; routes inbound `invoke-parent` frames to the granted adapter and posts back `ok-parent` / `error-parent` — with a targeted `error-parent` fallback when the worker asks for an ungranted interface), `packages/host-component/src/loader.ts` (new `grants` option on `LoadHostComponentOptions` — the worker path derives the `capabilities` descriptor list from `[...grants.entries()]`, forwards descriptors through the bootstrap frame, wires the same grants map into `createWorkerProxy`; trusted-realm + portable-wasm-browser-fallback paths ignore `grants` because capabilities in those modes are ambient), `packages/host-component/src/adapter.ts` (registers `WorldDescriptor` entries for `wasmos:log/log-with-audit@0.1.0` and `wasmos:log/audit-sink@0.1.0` — same LEVEL / STRING validators as the log-implementer world). `examples/js-host-log/wasmos-extension.audit.json` + `extension-audit.mjs` + `consumer-audit.mjs` + `test/consumer-audit.test.mjs` (extension implements `log-with-audit` via `createExtension(context)`, consumer grants a parent-side audit-sink adapter, e2e proves four writes produce four ring-buffer entries AND four audit entries in matching order). `@wasmos/host-component/worker/context` added as a new subpath export. Vitest suite grew from 105 to 136 tests (10 new envelope / capability-array guard cases, 8 new dispatcher capability-injection + reverse-invoke correlation + timeout + dispose cases, 4 new proxy-side reverse-invoke cases, 3 new loader-side grant cases + 1 new example e2e; every Phase-1 / Phase-2 / Phase-3 test still passes). **Design constraints honoured:** the capability boundary IS the wire (every reverse-invoke serializes through structured-clone; the adapter API surface stays JSON-shape-in / JSON-shape-out); portable-wasm mode still does NOT grow capabilities (componentize-js's own capability-import story is a Phase-4+ integration); trusted-realm stays unchanged; Rust-side registry polymorphism stays deferred.
- ~~**Phase-3 candidate: portable-wasm fallback wiring.** `isolation: "portable-wasm"` triggers a `componentize-js` build during package publish; the same JS source produces both a browser-native artifact and a `.wasm` component for non-browser hosts. Two-target build tooling.~~ **Shipped 2026-08-07.** Landing: `packages/host-component/src/loader.ts` (`portable-wasm` no longer throws — the loader falls back to the trusted-realm import in the browser realm, or the worker path when the manifest declares `portable.browserFallback: "worker"`; adds `HostComponent.wasmArtifact` surfacing the URL of the `.wasm` sidecar for downstream deployment tooling), `packages/host-component/src/types.ts` (`ComponentImplementation`'s `wasm` variant carries `artifact` + `world` — `binary` kept as a deprecated alias for pre-Phase-3 callers; `WasmosExtensionManifest` gains an optional `portable: { wit, output?, artifact?, browserFallback? }` block), `packages/host-component/src/manifest.ts` (schema + parser recognise the new block), `packages/host-component/scripts/pack-portable.mjs` (the `vela pack --portable` script — reads a portable manifest, spawns a resolver subprocess to locate `@bytecodealliance/componentize-js` in the extension package's own node_modules, invokes it against the manifest's WIT + world, writes the `.wasm` to `portable.output`, and emits a companion `<manifest>.built.json` with `portable.artifact` populated), `examples/js-host-log/wasmos-extension.portable.json` + `consumer-portable.mjs` + `test/consumer-portable.test.mjs` + README entry (worked-example portable-wasm variant; e2e test proves the browser-fallback round-trip and gates the post-pack artifact-discovery case on the built manifest's presence via `describe.skipIf`). Vitest suite grew from 94 to 105 tests (3 new portable-wasm loader cases + 8 new pack-script cases). `@bytecodealliance/componentize-js@^0.22.0` remains an OPTIONAL peer dependency the runtime library does not require — only the pack step needs it; extension authors install it locally via `pnpm add -D @bytecodealliance/componentize-js` when they want to produce the sidecar. Verified end-to-end: the pack step produces a ~12 MB `.wasm` component from the worked example's 30-line extension.
- ~~**Companion spec.** A `docs/vela-js-host-components.md` deep-dive covering the full generator design, the worker dispatcher wire shape, the manifest schema, and worked examples (a JS Vela extension implementing `wasmos:log`, a marketplace extension in worker mode, a portable extension flowing through `componentize-js`). Not part of this decision's landing; a follow-up doc PR.~~ **Shipped 2026-08-07.** See [`docs/vela-js-host-components.md`](./vela-js-host-components.md).
- ~~**JSPI adapter is a Phase-4+ optimization.** When shipped, it lets synchronous-shaped Wasm callers invoke async JS host components without explicit future/pollable plumbing on the caller side, in browsers that expose it. The WIT contract does not change.~~ **Shipped 2026-08-08 (Phase-4).** Landing: `packages/host-component/src/jspi/` (`availability.ts` — `jspiAvailable()` peer of `@wasmos/sdk`'s own probe with no `@wasmos/sdk` transitive dep; `adapter.ts` — `createJspiAdapter(hostAdapter)` wraps a trusted-realm or worker `HostAdapter` in `WebAssembly.Suspending`-shaped import values plus `isJspiAdapter` + `JspiUnavailableError`; `index.ts` — barrel), subpath export `@wasmos/host-component/jspi` (side-effects-safe — no globals installed at module load), `packages/host-component/src/loader.ts` (`LoadHostComponentOptions.jspi: true` opt-in wraps the resulting adapter with `createJspiAdapter` when the browser exposes JSPI; silent-with-warning fallback via `LoadHostComponentOptions.logMessage` — defaults to `console.warn` — when JSPI is unavailable; portable-wasm mode is a no-op-with-warning because componentize-js has its own async model via its embedded JS engine's promising boundary; `HostComponent.jspi: boolean` reified indicator). Manifest schema unchanged — JSPI is a caller-side loader option, not an extension author's declaration (per D-019 property 4: WIT is the stable contract; JSPI is a transport-level optimization). Vitest suite grew from 136 to 162 tests (21 new adapter/availability cases using a mock `WebAssembly.Suspending` constructor + 5 new loader-side JSPI opt-in cases). `examples/host-component-jspi-probe/` + `tests/browser/host-component-jspi.spec.ts` (9 Playwright tests — 3 assertions × chromium / firefox / webkit — cover capability probe + JS-side round-trip + a hand-crafted 66-byte core-Wasm module whose promising-wrapped export invokes the suspending import). Cross-engine verification builds on D-012 §"Cross-engine JSPI landing (2026-08-06)" which confirmed `WebAssembly.Suspending` + `WebAssembly.promising` ship and are functional on all three Playwright-bundled engines. **Design constraints honoured:** the WIT contract does NOT change (future/pollable surfaces remain the stable representation); JSPI is opt-in per-caller (different callers of the same extension can pick differently); fallback is silent-with-warning (a bundle can ship one code path that works with and without JSPI); portable-wasm mode does NOT get JSPI wrapping in this wave (componentize-js's own capability-import/async story is a Phase-4+ integration — cross-referenced from the cross-worker capability-granting bullet above); no new npm deps (JSPI is a browser primitive).
- **Extension marketplace surface.** Isolation policy + capability manifest + audit records for third-party extensions are prerequisites for a marketplace channel; a separate cross-repo landing (probably WasmOS-side).
- **First Phase-3 demo composing a WIT-typed WasmOS component in the browser (shipped 2026-08-09).** The vela-dashboard demo's dataset provider went from JS-wrapper-around-DuckDB (`@duckdb/duckdb-wasm`) to WIT-typed wasip2 component (`ducklink_core.wasm` via `@wasmos/dataset-ducklink`). The SAME wasm binary runs native under wasmtime as a wasip2 CLI (`ducklink_cli`) and in-browser via `@tegmentum/wasi-polyfill` + [jco](https://github.com/bytecodealliance/jco). This is the D-019 "WIT is the contract; wasm is one implementation strategy" thesis in production — the dashboard consumer speaks the shipped `Dataset` interface, and the runtime binds it to the WIT `duckdb:component/database` world exposed by the DuckLink component. Two providers of the same interface ship (`@wasmos/dataset-duckdb-wasm` remains as the shorter-path fallback per its README) — the swap between them is one line in `examples/vela-dashboard/src/main.mjs`. Bindings for the DuckLink WIT are generated by `wit-js-bindgen` (elena-wasm's uniform binding generator, extended via a new `just gen-ducklink` recipe) and committed under `packages/dataset-ducklink/src/bindings/`. See [PLAN.md §14.21](../PLAN.md).

---

## Cross-repo composition pointer — `wasmos:rich-text-doc` × `wasmos:crdt` (shipped 2026-08-09)

Not a new decision — a record of the first WasmOS-side cross-repo composition in the Vela stack. `crates/wasmos-rich-text-doc-crdt/` (row B1 of the rich-text-editor plan; see [`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md) + [PLAN.md §14.12](../PLAN.md)) implements the `RichTextDoc` trait from row A1 (`wasmos-rich-text-doc`), but delegates per-document persistence to the sibling [`wasmos-crdt`](https://github.com/tegmentum/wasmos-crdt) capability's `wasmos_crdt_provider::CrdtDocument` handle opened through a `wasmos_crdt_registry::CrdtRegistry`. Sibling-checkout convention mirrors what `wasmos-vela-substrate` did for `wasm-continuity` and `identity-passkeys` did for `passkey-server` — path-dep to `../../../wasmos-crdt/crates/*` with a `.claude/worktrees/wasmos-crdt` symlink in fleet worktrees. Loro is the default provider per the plan doc's design call (widest sub-cap coverage for a Lexical-shaped tree editor); per-doc override via `DocConfig::provider_id`. Patches on the WIT wire remain opaque `list<u8>` — A1's design commitment unchanged — carrying `wasmos:crdt`'s framed delta bytes (`WMCRDT01`-magic + provider-id + provider-native payload). This composition establishes the pattern for future WasmOS-side capabilities Vela consumes: sibling checkout + path-dep + additive-only integration with the trait's existing consumers.

## D-020 — Runtime-guest as the browser lane for wasip2 components

**Status:** accepted, 2026-08-14
**Affects:** [vela-wasmos-browser-runtime.md](./vela-wasmos-browser-runtime.md), [vela-strategy.md](./vela-strategy.md), [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md)
**Depends on:** [D-002](#d-002), [D-013](#d-013), [D-015](#d-015), [D-019](#d-019)

### Decision

**Browser-lane wasip2 component instantiation goes through a portable wasm-cm interpreter driven from a JS-side driver, not through jco's canonical-ABI decomposition + `@tegmentum/wasi-polyfill`'s runtime binding.** D-019's "WIT is the contract; wasm is one implementation strategy" thesis is completed for the browser deployment by ADDING an implementation strategy — the runtime-guest — that runs any wasip2 component regardless of size or WIT type complexity, on the same JS engine any other browser workload uses, with no nested VM at the boundary.

Concretely, the browser lane is a five-layer stack:

1. **`wit-js-bindgen --role runtime-guest`** — a new emitter role in the sibling `~/git/wit-js-bindgen` repo (alongside `--role consumer` / `--role implementer`). Produces `<world>.runtime-guest.mjs` + `.d.mts` bindings whose `bindRuntimeGuest` / `registerHostProviders` speak the wasm-cm byte-frame codec directly — no jco decomposition, no wasi-polyfill runtime dependency. The codec covers 25 tags (primitives, records, tuples, variants, enums, flags, option, result, list, own/borrow); deferred: `stream<T>` / `future<T>` / `error-context`.
2. **`@tegmentum/wasmos-browser`** — boot scaffold in `~/git/wit-js-bindgen/examples/wasmos-browser/`. Fetches `wasmcm_runtime_guest.wasm`, wires the host-side transport + embedder-callbacks, exposes the driver: `parseComponent` / `registerHostProvider` / `registerRouter` / `instantiateWithImports` / `callExport` / `resetAfterTrap` / `onImportedResourceDrop`.
3. **`@wasmos/runtime-guest-bridge`** — runtime scaffolding in elena-wasm. WASI provider factory (`buildWasiImpls` / `createWasiProviders` / `createWasiProvidersWithLifecycle` / `createStandardPolyfill`); driver-serialization proxy (`serializeDriverCallExport`); imported-resource-drop wiring (`wireDropDispatchers`); stream-error result-shape adapter for wasi-polyfill's `Promise<value> | throws` convention; naming helpers matching the emitter's `safe_ident` rules.
4. **`wasm-cm/crates/wasmcm-runtime-guest`** — the portable interpreter itself, compiled to wasm. Runs inside the browser's own wasm engine (V8 / SpiderMonkey / JSC) with JSPI for async host-callback unwind. The interpreter's own compile path uses async `WebAssembly.compile` under JSPI mode so browsers' >8MB main-thread sync-compile restriction doesn't apply.
5. **`wasm-cm/crates/wasmcm-runtime`** — host-side runtime types + trampolines + observer registration + reentrancy guard. Cross-scope Ref resolution + type-flattening walker family thread `local_types` through every synthesis-time / bind-time walker to prevent numerically-collided Refs from tripping the cycle guard.

**JSPI is the async-boundary mechanism.** `WebAssembly.promising` wraps large host callbacks; `_jspiMode` gate in the driver decides Suspending-wrap; `bootRuntimeGuest`'s default is `'auto'`. Sync-only mode remains available for callers that opt out explicitly.

**wasi-polyfill remains as the WASI plugin implementation source inside the bridge.** Consumers no longer import wasi-polyfill directly; the bridge adapts its plugin bundle (cli / clocks / io / filesystem / random) onto the byte-frame provider protocol. jco is not in any consumer's dependency tree; it lingers only as an optional peer of wasi-polyfill (not a hard transitive).

### Closed alternatives

- **"Continue routing browser-lane instantiation through jco + wasi-polyfill's `RuntimeBindgen`."** Rejected. jco decomposes the component into core modules and generates JS bindings at instantiate time; the browser refuses to sync-compile core modules larger than 8 MB on the main thread (Wall A). Async-shifting jco's compile path is a jco-side landing; using the wasm-cm portable interpreter — which already does its own decomposition inside wasm with the async compile boundary in the driver — bypasses that class entirely and removes a substantial runtime dependency.
- **"Adopt `@tegmentum/wasmos-host-js`'s `buildDefaultPolyfill` as the drop-in replacement for wasi-polyfill in the bridge."** Rejected (see nh4 investigation). `wasmos-host-js` WRAPS wasi-polyfill (does not replace it) and returns a jco-compat imports bag via `buildFreshWasi({jcoCompat:true})` — the exact shape the bridge deliberately avoids so raw u32 handles cross the byte-frame boundary. wasmos-host-js sits one abstraction above the runtime-guest driver, not at the same level. jco footprint reduction is already achieved (zero source imports in consumers); further wasi-polyfill retirement would be an inline-plugins or upstream landing, not a wasmos-host-js swap.
- **"Rebuild the emitter output on every consumer bootstrap so `.mjs` async and `.d.mts` type declarations can't drift."** Rejected. Fix the emitter instead — teach `wit-js-bindgen --role runtime-guest` to declare async-emitted methods as `Promise<T>` in `.d.mts` (see nk1 landing). Static enforcement at compile time closes the drift class; runtime regen-on-boot is expensive and hides bugs that TypeScript catches.
- **"Install driver-serialization proxies at the driver-acquisition site so every call is queued from t=0."** Rejected (see nl2 diagnosis). Boot-time calls don't have concurrent callers; installing the proxy pre-instantiate imposes an unnecessary microtask hop on every boot-time call. Install at the narrowest surface that can actually see concurrent callers — post-`instantiateWithImports`, before `bindRuntimeGuest`. The SDK `LiveInstance.callChain` pattern captures this at the abstraction-owning-the-driver layer.

### Consequences

- **A new elena-wasm package `@wasmos/runtime-guest-bridge` ships.** Exports listed above; public API stable at v0.1.
- **`docs/vela-wasmos-browser-runtime.md`** is the landing record. See it for the W1a-W6 sequence, the follow-up storm (B2/B3, F1-3, nf/ng/nh/nfr/nl/nm/nn series), the wall-by-wall progression (Wall A `>8MB main-thread compile` / Wall B `variable-held module specifier` / Wall C `cross-instance-nesting`), the cross-repo landings on wasm-cm and wit-js-bindgen main.
- **The Node smoke `pnpm smoke`** protects both consumer paths (dataset-ducklink `SELECT 1 -> ok`, host-component `write -> ok`) on push + PR via `.github/workflows/smoke-boot.yml`. An opt-in browser probe (`smoke:browser` — nightly + `workflow_dispatch`) protects the vela-dashboard end-to-end Playwright path.
- **Type surface prevents whole bug classes.** `RuntimeGuestDriver` + `RuntimeGuestJspiDriver` + `AnyRuntimeGuestDriver` union force async-aware call sites at compile time (nfr3); emitter `Promise<T>` declarations force `await` on async-emitted bindings (nk1); the imported `[resource-drop]` observer is opt-in through `wireDropDispatchers` with a partial-resolution audit trail (nn2).
- **The `@wasmos/sdk` `LiveInstance.callChain` pattern is the recommended abstraction.** Consumers driving the raw driver (dataset-ducklink, host-component portable-wasm mode) use `serializeDriverCallExport` from the bridge as the raw-driver escape hatch, installed at the narrowest concurrent-driven surface.

### Consequences for what's already built

- **`@wasmos/dataset-ducklink`** ships on the runtime-guest lane. The DuckLink 44 MB wasip2 component (`ducklink_core.wasm`) boots in Chrome via the runtime-guest driver + polyfill + stubs for `duckdb:extension/*` and `tvm:memory/*`; `db.execute('SELECT 1')` returns rows end-to-end.
- **`@wasmos/host-component`** portable-wasm mode routes componentize-js output through the runtime-guest lane (`loadPortableRuntimeGuestHostComponent`). `HostAdapter.invoke` speaks the same shape as trusted-realm / worker modes.
- **`@wasmos/sdk`** boots via `@tegmentum/wasmos-browser`'s `bootComponentGuest`; Vela component demos (counter, form-workspace, terminal, etc.) inherit.
- **Vela dashboard demo (`examples/vela-dashboard`)** renders DuckLink-backed data end-to-end in Chrome, page-error-count zero, three panels populated.
- **D-015 auth capability enforcement composes unchanged.** WASI plugin implementations still flow through the polyfill; capability gating is unchanged.
- **D-019's three isolation modes remain the deployment surface.** Runtime-guest is the browser-lane implementation of the `portable-wasm` mode's actual instantiation path; `trusted-realm` and `worker` modes are untouched by this landing.

### Follows-from

- ~~**`(iface, resource) → typeIdx` resolver.**~~ **Shipped 2026-08-15 (FU-1, elena-wasm side).** `wasmcm-tools-core::component_json::emit_json` was extended (cross-repo wasm-cm branch `fu1-emit-typeidx` at `38737d6`, pending user-side merge) to add a `resources: [{name, typeIdx}]` array per instance import — byte-identical for non-resource imports; SHA receipts refreshed. `driver.introspect(instanceHandle) → ComponentIntrospection` added to wasmos-browser (wit-js-bindgen branch `fu1-driver-introspect` at `2801bf2`, pending user-side merge) wrapping the two-call length-probe of `wasmcm_instance_introspect`. Elena-wasm bridge (`e9af0bd`) ships `buildResolveTypeIdxFromIntrospect(manifest)` O(1) lookup helper + feature-probed adoption in both consumers via `typeof driver.introspect === "function"` (absent-method falls through to the no1 stub — no regression on drivers predating the landing). Once the two cross-repo branches merge and consumers rebuild against the newer wasmos-browser, `wireResult.unresolved` drops to zero for both dataset-ducklink and host-component. Bridge tests 108/108; new `buildResolveTypeIdxFromIntrospect` cases (fixture with multiple imports+resources, unknown iface, unknown resource, corrupted introspect).
- ~~**Full retirement of `@tegmentum/wasi-polyfill` from the bridge.**~~ **Shipped 2026-08-15 (FU-2, Path A).** New elena-wasm package `@wasmos/wasi-plugins` ports the io/cli/clocks/filesystem/random plugins from wasi-polyfill under permissive license (per-plugin commits `b04f4fb`/`40796a5`/`78ea867`/`337f4fa`/`3027cfb` + scaffold `189e9fa` + tests `74ac062`). Bridge rewire (`2ce3af4`) replaces the six sub-path imports from `@tegmentum/wasi-polyfill/wasip2` with one top-level import from `@wasmos/wasi-plugins`; `createStandardPolyfill` now assembles the polyfill from the five per-family `PluginBundle`s. `pnpm-lock.yaml` wasi-polyfill entries dropped from ~20+ to 0. Filesystem `impl-{opfs,idb,overlay}` intentionally not ported (browser-API surface not exercised by the runtime-guest lane; documented in `ATTRIBUTION.md`; copy from upstream later if needed). Tests: new `@wasmos/wasi-plugins` 20/20; bridge 89/89; dataset-ducklink 32/32; host-component 173/173; zero regressions. Path B (upstream move to `~/git/wasmos`) remains open as future consolidation when wasmos-side owns WASI plumbing.
- **wasm-cm walker family completeness.** Post-instantiate value-lift/lower body-traversal sites (6 sites in `marshal.rs`) share the same `resolve_local_or_outer` scope-blindness that synthesis-time walkers now guard against. Not currently blocking any consumer; extend the pattern when a repro surfaces.
- ~~**The stream-error result-shape adapter is per-function-name-curated.**~~ **Shipped interim Path C 2026-08-15 (FU-4).** The per-function-name-curated map in `packages/runtime-guest-bridge/src/result-shape-adapter.ts` (13 entries for `wasi:io/streams`) is replaced with structural detection at wrap time: `wrapResultReturningFn` folds throws → `{tag: "err", val}`, passes already-shaped `{tag: "ok"|"err", val}` through unchanged (exactly-two-key gate), and wraps everything else → `{tag: "ok", val}`. The wrap decision is gated per-interface by a 1-entry `RESULT_ADAPTED_INTERFACES` opt-in (`wasi:io/streams` → `stream-error` today) with a 2-entry `SHOULD_NOT_WRAP` exclusion set for `own<T>`-returning `subscribe` fns — total curated data drops from 13 per-fn entries to 3. Any future fn added to `wasi:io/streams` (or another opted-in throws-on-error surface like sockets) is auto-wrapped without editing the bridge. Runtime cost per call is one typeof + `Object.keys().length` check on the return value; no deep inspection. `RESULT_SHAPE_ADAPTERS` is preserved as an empty frozen export for BC. `wrapResultReturningFn`'s external signature is unchanged. Tests: 103/103 (up from 89) in `@wasmos/runtime-guest-bridge`; 32/32 dataset-ducklink; 173/173 host-component; zero regressions. The interface-level opt-in gate (rather than "wrap every polyfill fn universally") preserves correctness for non-`result<T,E>` imports like `wasi:random.get-random-bytes` — the emitter's `list<u8>` router would silently corrupt a wrapped return into `Uint8Array(0)`. Long-term Path B (emitter-emitted per-binding shape map from wit-js-bindgen) remains open when a future consumer wants the last curated interface-flag gone; interim Path C unblocks every new throws-on-error surface today.

---

## First end-to-end collaborative editing app — Vela Notion (shipped 2026-08-09)

Not a new decision — a record of the first Vela app that composes rich-text authoring + a CRDT-backed provider + policy DSL gating end-to-end. `examples/vela-notion/` (row B2 of the rich-text-editor plan; see [`docs/vela-phase-3-notion.md`](./vela-phase-3-notion.md) + [PLAN.md §14.15](../PLAN.md)) mounts A2's `@vela/rich-text` editor bound to a new `@wasmos/rich-text-doc-loro` browser-side provider satisfying the same `wasmos:rich-text-doc` contract A1 shipped. The browser-side provider wraps [`loro-crdt`](https://www.npmjs.com/package/loro-crdt) — Loro's official JS wasm binding, THE SAME Loro library the sibling `wasmos-crdt` Rust registry's default provider wraps. This is honest CRDT semantics in the browser: not a mock, not last-writer-wins at the store layer, and (in principle) wire-compatible with the Rust-side provider once a transport bridges the two. Cross-tab peer transport uses `BroadcastChannel` — same-origin only — and the demo documents cross-node peer transport (WebRTC / WebTransport per [D-010](#d-010)) as a future landing. The `createLoroCrdtDocumentStore({ channel })` seam accepts a `BroadcastChannel`-shaped bridge (`postMessage` / `onmessage` / `close`), so wiring a real overlay is a plumb-in rather than a rewrite. The demo also composes the [D-017 policy DSL](#d-017) — a JS mirror of `examples/vela-notion/policy/notion.policy` gates per-page read + edit; an admin-only page renders as read-only for non-admins with the editor mount suppressed. This landing closes the [vela-strategy.md §3 Example 3 Notion](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3) target and completes the sixth Phase-3 rewrite.
