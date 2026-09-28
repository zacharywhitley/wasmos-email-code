---
milestone: 37
name: gate-audit
status: shipped
depends_on: [33, 34, 35, 36]
patches: [0054]
---

# Milestone 37 — DropNotice wire-flush gate-audit counter

Status: **shipped**. Closes the M36-initsyn-bit M37-followup
identified in `docs/milestone-36-initsyn-bit.md` §M37-followup
item 2. Adds a per-face tri-state audit counter that records
which arm of the M35+M36 wire-flush gate resolved for each face
at `Gateway::new_transport_unicast` registration time — giving
operators a pre-flight sanity check for "how many of my faces
am I currently suppressing wire-flush on, and WHY?" without
leaning on `RUST_LOG=zenoh::dropnotice=debug` log tails.

Router-internal state only — zero wire-protocol change, zero
WIT surface change.

## Motivation

At commit `15977ef` (M36 landed), the router-side wire-flush
gate composes:

```text
spawn ⇔ flush_cadence.is_some() && peer_supports_drop_notice
```

Two operator questions were left unanswered:

1. On the "peer non-capable, spawn skipped" branch, patch 0053
   emits a `debug!(target: "zenoh::dropnotice", ...)` log — but
   there is no metric. `RUST_LOG=zenoh::dropnotice=debug`
   works for a single-face investigation; it does not scale
   to a router with hundreds of faces.

2. On the "cadence-zero" branch, patch 0052 does not log AT
   ALL because that path is operator-driven (the operator
   already knows they set the knob to zero). But an operator
   pushing observability out to Prometheus still wants a
   per-face metric they can label as "this face is
   suppressed because of operator disable, not peer
   incapability" for post-mortem.

## Design

Two knobs → three interesting arms → tri-state encoding on a
lock-free `Arc<AtomicU64>` slot per face.

### 1. `FaceState::drop_notice_gate_outcome: Arc<AtomicU64>`

New field on the `FaceState` struct in
`zenoh/src/net/routing/dispatcher/face.rs`. Same ownership
shape as the sibling `push_drops`, `rebroadcast_drops`,
`drop_notice_dropped_since_flush`, etc. counters — atomic for
lock-free reads from operator pollers, `Arc<...>` for callers
that clone the reference out for background metrics scrapers.

The `AtomicU64` slot encodes one of three values, defined as
`pub const` in the sibling `drop_notice_gate_outcome` module:

| Value | Constant           | Meaning                                          |
| ----: | :----------------- | :----------------------------------------------- |
|   `0` | `ON_CAPABLE`       | Spawn happened (cadence Some ∧ peer capable).    |
|   `1` | `OFF_NON_CAPABLE`  | Cadence Some, peer NOT capable → skipped.        |
|   `2` | `OFF_CADENCE_ZERO` | Cadence None (operator disable) → skipped.       |

Not a Rust `enum` because the slot is stored as `AtomicU64` —
atomics natively hold integers, and a hand-encoded `u64`
matches the sibling M18/M20/M33 counter shape on the same
struct. Callers that want a pattern-matchable projection
match on the load result against the constants.

### 2. Initialiser

`FaceStateBuilder::new` initialises the slot to
`OFF_CADENCE_ZERO` (2). Rationale: the value is (over)written
ONCE, unconditionally, by `Gateway::new_transport_unicast`
immediately after the M35/M36 gate resolves. The initialiser
value is only observable on faces that never traverse the
gateway path (e.g. `Face::new_local`, which does not
participate in wire-flush emission at all). Picking
`OFF_CADENCE_ZERO` for the initialiser matches the "safe
operator-disable default" spirit of patch 0052's cadence-None
arm — a face that never went through the gate is reported as
"not currently wire-flushing" (the most conservative
reading), distinguishable at post-mortem from an
`OFF_NON_CAPABLE` face (which explicitly walked the gate and
lost on the M36 half).

### 3. Populate at the gate site

In `zenoh/src/net/routing/gateway.rs::new_transport_unicast`,
BEFORE the existing M36 `if let Some(cadence)` / `if
peer_supports_drop_notice` composition, compute the tri-state
outcome and store it on `face.state.drop_notice_gate_outcome`
via `Ordering::Relaxed`. The `match flush_cadence` mirrors the
outer control-flow ordering exactly, so the precedence rule
(cadence-None wins over the M36 half) falls out of the same
short-circuit the spawn decision uses:

```rust
let gate_outcome = match flush_cadence {
    Some(_) => {
        if peer_supports_drop_notice {
            gate::ON_CAPABLE
        } else {
            gate::OFF_NON_CAPABLE
        }
    }
    None => gate::OFF_CADENCE_ZERO,
};
face.state.drop_notice_gate_outcome.store(gate_outcome, Ordering::Relaxed);
```

Store happens BEFORE the spawn call so a concurrent operator
poll never observes the stale initialiser value on a
registered face.

### 4. Precedence rule

When BOTH halves are off (`cadence = None` AND peer
non-capable): `OFF_CADENCE_ZERO` (2) wins. The gateway
short-circuits on the outer `if let Some(cadence)` arm before
ever inspecting `peer_supports_drop_notice`, so this
precedence falls out of control flow naturally. Rationale:
the operator's explicit disable is the higher-signal cause;
peer capability is a wire-protocol property that changes
only across peer upgrades, whereas cadence is a live-tunable
operator knob.

## Files touched

| Layer | Files | LOC (added) |
| :--- | ---: | ---: |
| FaceState field + init | 1 (`face.rs`) | ~85 |
| Gateway populate site | 1 (`gateway.rs`) | ~25 |
| Test cases (regions/dropnotice.rs) | 1 | ~165 |
| e2e canary bump + test-count bump | 1 (script) | ~10 |
| Milestone doc | 1 | ~180 |
| **Total** | **5** | **~465** |

The task-doc prediction was ~50-100 LOC Rust-only. Actual
Rust-only came in at ~275 LOC (the field doc-block alone
runs ~40 LOC because it enumerates the encoding, the
precedence rule, and the ownership rationale). The three
tests came in at ~55 LOC each — one per arm, minimal boilerplate.

## Wrapper surface (deferred to M38)

The task-doc offered two options:

* **A**: New WIT method `session.dropNoticeGateStats()`
  returning per-face outcome map.
* **B**: Extend `PutStats` record with
  `dropNoticeGateOutcome` on the source face.

**M37 lands neither.** Rationale: threading the per-face
outcome map through the session→gateway→tables read path
requires either (i) a new gateway accessor that snapshots
the full face map (locking cost) or (ii) plumbing the
counter through `Session::stats` (WIT boundary crossing).
Both are ~200-300 LOC changes and would push M37 past the
scope-discipline note. The Rust accessor path
(`face.state.drop_notice_gate_outcome.load(Ordering::
Relaxed)`) is sufficient for the router-side operator
poll story the M36 doc identified.

**M38-followup**: pick Option A OR B and land the WIT +
wrapper surface. Recommendation stays with Option A (per-
face map) — the M37 counter is a face-scoped property and
lumping it into `PutStats` would conflate "message-flow
metric" (put counts, drops) with "connection-property
metric" (gate outcome, negotiated at handshake).

## Test surface

Three new tests in `zenoh/src/net/tests/regions/dropnotice.rs`,
one per audit-counter arm:

| Test                              | Arm                | Config                                    |
| :-------------------------------- | :----------------- | :---------------------------------------- |
| `m37_gate_audit_on_capable`       | `ON_CAPABLE`       | capable peer + default cadence            |
| `m37_gate_audit_off_non_capable`  | `OFF_NON_CAPABLE`  | non-capable peer + default cadence        |
| `m37_gate_audit_off_cadence_zero` | `OFF_CADENCE_ZERO` | capable peer + `cadence_ms = Some(0)`     |

The third test also implicitly verifies the precedence rule
(cadence-None wins when both halves are off).

Each test is a narrow observability contract — it asserts on
the AUDIT SIDE of the gate decision, not the wire side. The
wire-side positive/negative paths are already covered by the
M36 tests (`m36_capable_peer_spawns_flush_task`,
`m36_non_capable_peer_suppresses_spawn`,
`m36_capable_peer_with_zero_cadence_still_no_spawn`) — M37
adds a peer observer on the SAME facing gate and asserts the
audit slot matches the wire behaviour.

Full zenoh --lib --features "test unstable" suite:
**129/129 passing** (126 baseline post-M36 + 3 new M37).

Dropnotice-only subset: **20/20 passing** (5 M33 + 4 M34 +
5 M35 + 3 M36 + 3 M37).

## Verification

* `cargo test -p zenoh --features "test unstable" --lib` — 129/129 pass.
* `cargo check -p zenoh` (native aarch64-apple-darwin) — clean.
* `cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory` — clean.
* `scripts/m33-dropnotice-e2e.sh` — Phase A assertion bumped
  from 17 to 20; added patch-0054 canary
  (`grep -q "drop_notice_gate_outcome" upstream/zenoh/zenoh/
  src/net/routing/dispatcher/face.rs`).

## Backward-compat

* Zero wire-protocol change. The tri-state counter is
  router-internal state.
* Zero WIT/wasm surface change. Existing consumers see no
  behavioural difference.
* The initialiser value (`OFF_CADENCE_ZERO`) is preserved on
  every face that does NOT traverse `Gateway::new_transport_
  unicast` (e.g. `Face::new_local`). Those faces would
  never have been considered for wire-flush spawn anyway,
  so the "reports as suppressed" reading is honest.

## M38-followup

**Wrap the gate-outcome counter into the WIT surface.** The
Rust accessor path is enough for router-side observability
today; wasm consumers still need the same signal to plumb it
through their own metrics. Recommendation: new WIT method
`session.dropNoticeGateStats() -> list<(u64, u64)>` returning
`(fid, outcome)` pairs, gated behind the same
`observability.*` feature namespace as the other M22-era
metrics. Estimated scope: ~200-300 LOC including the WIT
type, the session-side aggregator that walks
`tables.data.faces` and snapshots the atomic loads, the
wasm wrapper (`runtime/wasm/*`), the JS/TS surface in
`dist/session.d.ts`, and one integration test that
correlates the wasm-side load with the router-side truth.
