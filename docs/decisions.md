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
