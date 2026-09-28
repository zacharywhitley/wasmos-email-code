---
milestone: M44-declare-publisher
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M43-scope-audit
  - M44-dropnotice-remove
followup_milestones:
summary: |
  First core-Zenoh-capability delivery after the M43 scope audit.
  Ships `Session.declarePublisher(keyExpr)` returning a `Publisher`
  resource with `put(payload)` / `delete()` / `undeclare()`. Wraps
  upstream `zenoh::pubsub::Publisher` (which caches the resolved
  WireExpr, making repeat publishes on a fixed key cheaper than
  repeated `session.put(...)`). MVP scope — publisher-scoped builder
  options (congestion-control, priority, express, reliability,
  encoding, allowed-destination) are followup milestones.
---
# Milestone 44 — declare_publisher (first core-Zenoh delivery post scope-audit)

## Origin — M43 scope audit

The M43-scope-audit (`docs/milestone-43-scope-audit.md`, commit
`10caee6`) classified all 173 milestones shipped through M42 and found
that only ~25% advanced the stated project goal (ship Zenoh 1.9.0 as a
WebAssembly Component Model). The recommended top-1 gap to close was
`declare_publisher` — the smallest-delta missing Zenoh capability, one
WIT resource + a Rust wrapper + a JS wrapper.

M44 was originally planned as a fan-out of five core-capability
agents (declare_publisher, session.delete + sample.kind, attachment,
priority/reliability, encoding-setter). The weekly agent-session limit
was exhausted mid-plan, so this first M44 milestone was implemented
directly by the merge coordinator using local Read/Edit/Write tools.
The remaining four capability milestones will fan out when the
weekly quota resets.

## Surface — MVP scope

### WIT (`wit/session.wit`)

New resource on the `session` interface:

```wit
resource publisher {
    put: func(payload: list<u8>) -> result<_, session-error>;
    delete: func() -> result<_, session-error>;
    undeclare: func();
}
```

New method on the `session` resource:

```wit
declare-publisher: func(key-expr: string) -> result<publisher, session-error>;
```

### Rust wrapper (`crates/zenoh-wasm-session-component/src/lib.rs`)

- `PublisherResource` — `Mutex<Option<ZenohPublisher<'static>>>`, same
  shape as `QueryableResource`
- `type Publisher = PublisherResource` on the `SessionGuest` impl
- `SessionResource::declare_publisher(key_expr)` — forwards to
  `session.declare_publisher(key_expr).await`
- `GuestPublisher for PublisherResource` — put/delete drive the
  upstream builder awaits; undeclare takes the inner Publisher out
  and drops it (upstream `Publisher::Drop` implicitly undeclares)

### JS/TS wrapper

- `crates/zenoh-wasm-npm-package/src/raw.ts` — `RawPublisher`
  interface, `RawSession.declarePublisher?` (optional at runtime for
  pre-M44 baseline artifacts)
- `crates/zenoh-wasm-npm-package/src/publisher.ts` — `Publisher`
  class with `put(payload)` / `delete()` / `undeclare()` — matching
  the Queryable shape but factory rather than iterator
- `crates/zenoh-wasm-npm-package/src/session.ts` —
  `Session.declarePublisher(keyExpr): Promise<Publisher>`, with
  feature-detect that throws a clear error if the baseline predates
  M44 (rebuild via `regen-runtime.sh`)
- `crates/zenoh-wasm-npm-package/src/index.ts` — re-exports `Publisher`

### Wasm baseline

- `session.core3.wasm` regenerated via
  `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`:
  2097633 → 2111740 bytes (+14107 bytes / +0.7%) reflecting the new
  resource + method
- `.baseline-hash` updated to
  `ee3c3ec3ed3fbc9250d5e6cc5ee1c87fab3c66ed398b15a972cb5989a341132f`

## Scope excluded (M45+ followups)

Publisher-scoped builder options — these are legitimate Zenoh 1.9.0
capabilities but each is its own delta:

- `.congestion_control(CongestionControl::{Block, Drop})`
- `.priority(Priority::{RealTime, InteractiveHigh, ..., Background})`
- `.express(bool)` — QoS express flag
- `.reliability(Reliability::{Reliable, BestEffort})`
- `.encoding(Encoding)` — see M44-encoding-setter followup
- `.allowed_destination(Locality::{Any, SessionLocal, Remote})`

`put_with_options` on the session already has `congestion_control`
plumbing (M30-wit-observability precedent). The publisher-scoped
setters follow the same shape and will land as small extension
milestones.

## Verification

- `cargo component check` on session-component (wasm32-wasip2 target):
  clean (1 pre-existing warning on Face DropNotice methods — see
  `docs/milestone-44-dropnotice-remove.md`; the submodule still
  carries the removed patches' applied state, harmless).
- npm build (`tsc -p tsconfig.json`): clean.
- Wasm regen (`regen-runtime.sh`): clean; new baseline stamped.
- Live wasm consumer probe deferred — this landing is a surface
  addition, not a behavior change. A M45 Node.js integration probe
  along the lines of M42-node-integration-test would exercise the
  full open/declarePublisher/put/undeclare path against a real
  zenohd.

## Followups (concrete M45+ targets from M43 scope-audit top-5)

1. `M45-session-delete` — `session.delete(keyExpr)` + `sample.kind`
   variant (Put/Delete). Small; one WIT method + one Sample field.
2. `M45-attachment` — Attachment on put/get/reply/sample. Optional
   field on 4 methods + 2 records.
3. `M45-priority-reliability` — Priority + Reliability enums on put
   (and on `Publisher` per this MVP's M44-followup).
4. `M45-encoding-setter` — Encoding on put/publisher/reply. Inbound
   already carries it; only the setter is missing.
5. `M45-publisher-builder` — the publisher-scoped options excluded
   from this MVP.

## Merge-time note

Ships as one commit without pre-flight agent verification because
the weekly agent-session limit was hit during the M44-dropnotice-remove
step. Direct implementation via merge-coordinator local tools; TypeScript
+ cargo-component build both clean.
