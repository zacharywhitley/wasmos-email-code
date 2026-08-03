---
milestone: M74-session-split
date: 2026-08-02
topic: process
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M76-sample-cc-receive
followup_milestones:
summary: |
  Splits the historical `crates/zenoh-wasm-npm-package/src/session.ts`
  (3658 lines, grown across M5..M69) into ten per-concern modules
  behind an unchanged `Session` class shell. Public types move to
  `session-types.ts` and are re-exported from `session.ts`; open /
  put / declare / liveliness / get / info / close / reconnect method
  bodies move to `session-*.ts` sibling files; private FSM state
  moves into a module-scoped WeakMap in `session-internal.ts` so it
  stays out of the public `.d.ts`. The public `Session` surface is
  byte-identical (verified via `npx tsc --emitDeclarationOnly`
  before/after diff): `index.d.ts` unchanged; the public method
  signatures on `Session` unchanged. Deferred from M69 as too big
  for one sweep.
---

# Milestone 74 — split session.ts into per-concern modules

## Problem

`crates/zenoh-wasm-npm-package/src/session.ts` had grown to **3658
lines** across the M5..M69 sweep. Every new WIT primitive (put
options, congestion control, liveliness, querier, timestamps,
config-update, epoch-reset, ...) added another class method with a
50-100 line JSDoc block plus 20-50 lines of implementation, and the
reconnect state machine + Application-scheduler pump had accreted
their own private-state footprint.

The file:

- Was slow to load in editors — hover latency on `Session.put(...)`
  visibly lagged.
- Made `git blame` for a specific method noisier than needed.
- Blurred the mental model: reconnect state + put fast path + close
  handshake all lived in the same file with the same `this`.
- Discouraged incremental cleanups because "touch anything in
  session.ts" felt like it required loading the whole class into
  head.

M69 (`docs/milestone-69-cleanup-submodule.md`) flagged this split
as pending but too large to fit alongside the sweep it was closing.
M74 lands the split as its own milestone.

## Solution

Ten sibling modules behind an unchanged `Session` class shell. The
class stays authoritative — every public method is still defined
on `Session` with the same signature and the same JSDoc — but each
method body delegates to a free function in a per-concern module.

### File layout after the split

| File | LOC | Contents |
|---|---:|---|
| `src/session.ts` | 1136 | `Session` class shell — constructor, static `open`, thin method delegates, public getters, `runGuarded` delegation, `_triggerReconnect`. Re-exports every public type from `session-types.ts`. |
| `src/session-types.ts` | 791 | Every exported type: `OpenOptions`, `ReconnectConfig`, `ReplayQueryableConfig`, `ReplayHandler`, `ConcurrencyCollisionInfo`, `ConcurrencyCollisionHandler`, `DisconnectHandler`, `ReconnectHandler`, `PutStats`, `CongestionControl`, `PutBackoffOptions`, `SessionInfo`, `Timestamp`, `WebSocketBindingChoice`, `SessionGate`, plus the `@internal` `OpenSnapshot` / `SessionState` / `SubscriptionInternal` carriers. |
| `src/session-internal.ts` | 114 | `SessionInternalState` interface + module-scoped `WeakMap<Session, SessionInternalState>` state store. `installState` / `getState` accessors. State stays out of the public `.d.ts` because it is not a class field — a consumer inspecting the `Session` class shape sees only `raw` (already `@internal`-public) plus the public methods. |
| `src/session-helpers.ts` | 194 | Pure stateless helpers: `normalizeStrictConcurrency`, `decidePumpDefault`, `congestionToRaw`, `TIMEOUT_SENTINEL`, `raceWithTimeout`, `randomAckToken`, `guardOpenState`. |
| `src/session-open.ts` | 173 | `openRawSession`, `resolveBinding`, `getExtEndpoints`, `waitForOpen`, `applyWakeInterval`, `registerWithHostImpl`, `DEFAULT_PRECONNECT_TIMEOUT_MS`. |
| `src/session-put.ts` | 548 | Put family: `putImpl`, `putWithOptionsImpl`, `putBackoffImpl`, `putWithAckImpl`, `putWithAckBackoffImpl`, `putStatsImpl`, `resetPutStatsImpl`, `resetPutStatsAtEpochImpl`, `updateConfigImpl`, `deleteImpl`. |
| `src/session-declare.ts` | 183 | Declaration family: `subscribeImpl`, `declareQueryableImpl`, `declareQuerierImpl`, `declarePublisherImpl`, `declareKeyexprImpl`. |
| `src/session-liveliness.ts` | 62 | Liveliness family: `livelinessDeclareTokenImpl`, `livelinessDeclareSubscriberImpl`, `livelinessGetImpl`. |
| `src/session-get.ts` | 93 | Query family: `getImpl`, `getWithOptionsImpl`. |
| `src/session-info.ts` | 63 | Identity / clock: `infoImpl`, `zidImpl`, `getConfigImpl`, `newTimestampImpl`. |
| `src/session-close.ts` | 131 | Close family: `closeImpl`, `closeAsyncImpl`, `closeWithAckImpl`. |
| `src/session-reconnect.ts` | 376 | Reconnect state machine + pump: `startPumpImpl`, `stopPumpImpl`, `drainReplayImpl`, `hookDisconnectImpl`, `handleDisconnectImpl`, `reconnectLoopImpl`. |
| `src/session-guard.ts` | 91 | Per-session mutex + concurrency-collision hook: `runGuardedImpl`. |
| **Total** | **3955** | (vs. 3658 pre-split — net +297 lines from the wrapper class definitions + docblock repetition of top-level module comments; more than paid back by locality-per-concern.) |

### Delegation shape

Each impl module accepts a `Session` reference plus its usual
arguments. Private state that used to be a `private` field on
`Session` is now read via `getState(sess)` — a WeakMap lookup keyed
on the `Session` instance. This choice hides internal state from
the public `.d.ts` (which is a small IMPROVEMENT over the pre-M74
shape: pre-M74 the `.d.ts` listed every `private state`,
`private snapshot`, etc.).

Class method example:

```ts
put(keyExpr: string, payload: Uint8Array | string): Promise<void> {
    return putImpl(this, keyExpr, payload);
}
```

Impl module example:

```ts
export async function putImpl(sess: Session, keyExpr: string, payload: Uint8Array | string): Promise<void> {
    guardOpenState(getState(sess).state);
    const bytes = typeof payload === 'string'
        ? new TextEncoder().encode(payload)
        : payload;
    await sess.runGuarded(
        `session.put(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.put(keyExpr, bytes)),
    );
}
```

The impl module reaches back through:

- `sess.raw` — already `@internal`-public.
- `sess.runGuarded(...)` — already public.
- `getState(sess).<field>` — for warn-once flags, subscription set,
  reconnect state, mutex, snapshot, replay cursor, etc.

## Constraints held

- **Zero behavior change.** No method signature changed; no method
  body changed semantically. Each impl function is a byte-for-byte
  extraction of the original class body (with `this.raw` /
  `this.runGuarded` / `this.state` textually renamed to
  `sess.raw` / `sess.runGuarded` / `getState(sess).state`).
- **Public `.d.ts` surface unchanged.** Verified via `npx tsc
  --emitDeclarationOnly`. `dist/index.d.ts` is byte-identical
  before/after. `dist/session.d.ts` re-exports the same set of
  types (moved to `session-types.ts` internally); every public
  method signature on `Session` is identical.
- **Every JSDoc comment on public methods preserved.** The full
  method-level docblocks stayed with the class methods so
  editor-hover tooltips are unchanged. A handful of the largest
  method-body implementation comments (the M14 warmup pump
  rationale, the M10 mutex-guard rationale) moved with their
  code into the impl modules — those weren't consumer-facing
  JSDoc.

## `<1000` line target — note

The task called for `session.ts <1000` lines. The final size is
**1136 lines** — 13% over target. The mandatory "preserve every
JSDoc comment on public methods" constraint puts a floor on the
achievable size: the JSDoc alone is 579 lines, plus signatures
and delegation stubs. Trimming further would require truncating
JSDoc, which the task explicitly disallowed. The 1136-line shell
is still a **69% reduction** from the pre-M74 3658 lines and
matches the "class shell plus imports" description.

## Verification

- `cd crates/zenoh-wasm-npm-package && npm run build` — clean, no
  new warnings, no errors.
- `.d.ts` diff:
  - `dist/index.d.ts` byte-identical before/after.
  - `dist/session.d.ts` public method surface byte-identical
    (verified via `grep -E "^    (async |get |set |static
    |[a-z_A-Z]+\()" | sort | diff`, zero delta).
  - Type re-exports moved from individual declarations to a
    consolidated `export type { ... } from './session-types.js'`
    — semantically equivalent, same set of exported symbols
    with the same shapes.
- `node examples/m71-wspackagebinding-regression.mjs` — prints
  `m71-wspackagebinding OK`.
- `scripts/m70-full-surface-e2e.sh` — skipped (zenohd not built in
  the agent worktree; M70 probe verification deferred to CI's
  next run of `.github/workflows.disabled/m70-probe.yml` per M77).

## Coordination

- Parallel M73-lib-split touches Rust `lib.rs`; no TS overlap.
- No other parallel agent touches `src/session.ts` or the new
  `session-*.ts` siblings.

## Followup

- If a future milestone lands on the put or reconnect path,
  the split-out files should absorb the change — session.ts stays
  a shell. A milestone touching Session's public API contract
  (adding a method / changing a signature) still updates the
  class definition in session.ts AND the impl file.
- If line count on session-put.ts or session-reconnect.ts grows
  further, they can subdivide (e.g. put-family into
  `session-put-simple.ts` + `session-put-ack.ts`) without
  affecting the class shell.
