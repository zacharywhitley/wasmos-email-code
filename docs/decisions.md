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
