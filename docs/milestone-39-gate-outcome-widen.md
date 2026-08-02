---
milestone: M39-gate-outcome-widen
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0060-gate-outcome-widen-per-face-override.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-gate-audit
  - M38-gate-audit-wit
  - M38-retune-override
followup_milestones:
summary: |
  Widens the M37 tri-state gate-outcome counter on
  `FaceState::drop_notice_gate_outcome` from three arms to four,
  splitting the M37 `OFF_CADENCE_ZERO (2)` into two distinct causes:
  the ambient `OFF_CADENCE_ZERO (2)` remains the global-default
  disable, and a new `OFF_PER_FACE_OVERRIDE_ZERO (3)` fires when a
  per-face entry in `observability.drop_notice_face_cadence_overrides`
  (patch 0057) explicitly set that face's cadence to 0. Precedence is
  updated so `OFF_NON_CAPABLE (1)` wins over both cadence-zero variants
  (a non-capable peer literally cannot receive the OAM, so cadence
  knobs are academic), and `OFF_PER_FACE_OVERRIDE_ZERO (3)` wins over
  `OFF_CADENCE_ZERO (2)` (the per-face override is more specific).
  The `TablesLock::update_config` walk (M38 site) now also emits the
  new value on every live retune, closing the M38 "counter not
  touched by walk" gap. WIT ABI unchanged (u8 already carried the
  encoding); TS wrapper widens the `outcome` string union with
  `'off-per-face-override-zero'`.
---
# Milestone 39 — Widen DropNotice gate-outcome to distinguish per-face override cadence-zero from global

Status: **shipped** (patch 0060 — renumbered from 0058 at merge; slots 0058 + 0059 taken by parallel M39 agents that landed first). Closes the M38-retune-override
landing doc §M39-followup:

> The M37 gate-outcome counter on FaceState (patch 0054) is NOT
> updated for override-driven spawn/disable transitions — left as an
> M39-followup because the counter's tri-state encoding
> (`ON_CAPABLE`, `OFF_NON_CAPABLE`, `OFF_CADENCE_ZERO`) would need a
> 4th arm to distinguish "spawned via override" or "override-disabled"
> from the M35/M36 disable causes.

Patch 0057 (M38-retune-override) added per-face cadence overrides
via `observability.drop_notice_face_cadence_overrides`, but the M37
tri-state audit counter could not distinguish two operator-driven
suppression causes: the global default `drop_notice_cadence_ms = 0`
(observability-wide disable) versus a per-face override to 0 (targeted
per-face silence). Both collapsed to `OFF_CADENCE_ZERO (2)`, which
made metrics dashboards blind to the operator's actual intent. M39
splits them.

## Encoding

`FaceState::drop_notice_gate_outcome: Arc<AtomicU64>` — same shape as
M37 (patch 0054); one new constant on the sibling
`dispatcher::face::drop_notice_gate_outcome` module:

```rust
pub mod drop_notice_gate_outcome {
    pub const ON_CAPABLE: u64 = 0;
    pub const OFF_NON_CAPABLE: u64 = 1;
    pub const OFF_CADENCE_ZERO: u64 = 2;
    pub const OFF_PER_FACE_OVERRIDE_ZERO: u64 = 3; // NEW (M39)
}
```

Encoding semantics:

| Value | Constant                       | Meaning                                                                     |
|-------|--------------------------------|-----------------------------------------------------------------------------|
| 0     | `ON_CAPABLE`                   | Resolved cadence Some AND peer M36-capable → spawn happened.                |
| 1     | `OFF_NON_CAPABLE`              | Peer did NOT advertise the M36 `SupportsDropNotice` bit.                    |
| 2     | `OFF_CADENCE_ZERO`             | Global `drop_notice_cadence_ms = 0` and no per-face override for this face. |
| 3     | `OFF_PER_FACE_OVERRIDE_ZERO`   | Per-face override map explicitly set THIS face's cadence to 0.              |

## Precedence rule (M39-updated)

When multiple gate-off reasons apply to the same face, the M39
resolver picks the highest-precedence arm:

1. `OFF_NON_CAPABLE (1)` — HIGHEST. Rationale: a peer that literally
   cannot receive the OAM makes any cadence discussion academic.
2. `OFF_PER_FACE_OVERRIDE_ZERO (3)` — beats `OFF_CADENCE_ZERO`
   because a per-face override is more specific than the ambient
   default (the operator explicitly targeted this face's zid).
3. `OFF_CADENCE_ZERO (2)` — lowest off-cause; the ambient default
   when neither of the above applies.

The M37 patch had `OFF_CADENCE_ZERO` win over `OFF_NON_CAPABLE` (the
gate short-circuited on `flush_cadence.is_none()` before consulting
`peer_supports_drop_notice`); M39 flips that. The flip is safe
because no pre-M39 test exercised the non-capable ∧ cadence-None
combination — `m37_gate_audit_off_cadence_zero` uses a capable peer,
`m37_gate_audit_off_non_capable` uses default cadence Some.

## Resolver — `Gateway::new_transport_unicast`

```rust
let gate_outcome = if !peer_supports_drop_notice {
    gate::OFF_NON_CAPABLE
} else if flush_cadence.is_some() {
    gate::ON_CAPABLE
} else if matches!(face_override_ms, Some(0)) {
    gate::OFF_PER_FACE_OVERRIDE_ZERO
} else {
    gate::OFF_CADENCE_ZERO
};
```

`face_override_ms: Option<u64>` comes from
`tables.data.drop_notice_face_cadence_overrides.get(&zid).copied()`
— the same lookup the M38 `flush_cadence` composition uses (see
patch 0057). The M39 arm-order encodes the precedence rule directly:
non-capable wins first, then ON_CAPABLE (Some flush_cadence), then
per-face override zero, then global zero.

The `matches!(face_override_ms, Some(0))` guard is exact — if the
override is `Some(n>0)` the resolver never reaches this arm because
`flush_cadence` would be `Some(n)` (ON_CAPABLE), and if the override
is `None` the resolver falls through to `OFF_CADENCE_ZERO` (which is
correct: no per-face override, so the global default is the cause).

## Resolver — `TablesLock::update_config` walk (M39 gap closure)

Patch 0057 added the M38 per-face walk to retune existing tasks on
`update_config` (the M37 site) but did NOT touch the M37 gate-outcome
counter. M39 closes that gap: the walk now computes the same
four-way encoding per face and stores it via
`face_state.drop_notice_gate_outcome.store(_, Relaxed)` before the
retune. Operator pollers now see the composed decision on live
config changes without waiting for the face to be re-created.

## WIT ABI — unchanged

The `drop-notice-gate-stat.outcome` field is `u8` (patch 0056,
M38-gate-audit-wit); the M39 encoding fits in `[0,3]` with no ABI
change. Only doc comments update. The
`crates/zenoh-wasm-session-component/src/lib.rs` u8 clamp
(`outcome.min(u8::MAX as u64) as u8`) is unaffected — values 0..3
pass through unchanged.

## TypeScript wrapper

`Session.dropNoticeGateStats()` (`crates/zenoh-wasm-npm-package/src/session.ts`)
widens the `outcome` string union:

```ts
export interface DropNoticeGateStat {
    faceId: bigint;
    outcome:
        | 'on-capable'
        | 'off-non-capable'
        | 'off-cadence-zero'
        | 'off-per-face-override-zero'   // NEW (M39)
        | 'unknown';
    outcomeCode: number;
}
```

`outcomeCodeToTag` gains a `case 3 → 'off-per-face-override-zero'`
arm; the `default → 'unknown'` fallback still catches any future
widenings. Pre-M39 consumers that switch on the union get a
non-exhaustive-check compile error — deliberate, so callers audit
their handling of the new arm.

## Tests

Two additive tests in
`upstream/zenoh/zenoh/src/net/tests/regions/dropnotice.rs`:

- `m39_override_zero_reports_off_per_face_override_zero` — capable
  peer + default cadence 250ms + override { pub_zid: 0 } → counter
  reads `OFF_PER_FACE_OVERRIDE_ZERO (3)`, both at face-creation time
  AND after a `TablesLock::update_config` walk with the same map
  (covers both resolver sites).
- `m39_non_capable_still_wins_over_per_face_override_zero` —
  non-capable peer + override { pub_zid: 0 } → counter reads
  `OFF_NON_CAPABLE (1)`, locking in the M39 precedence flip.

Total dropnotice suite: 30 tests (5 M33 + 4 M34 + 5 M35 + 3 M36 +
3 + 4 M37 + 4 M38 + 2 M39). Full `zenoh --lib --features "test
unstable"` suite: 139/139 passing (137 baseline + 2 new M39).

## Backward-compat

- Wire protocol unchanged. Router-internal state only.
- ABI unchanged. WIT u8 field still holds the encoding; only doc
  comments update.
- Pre-M39 consumers that read the u8 verbatim keep working; the new
  value `3` will appear only for faces whose zid has an override set
  to 0.
- Pre-M39 consumers that treat the tri-state as exhaustive (case
  0/1/2 with a panic on default) will see the new value as unknown —
  the wrapper's `outcomeCodeToTag` fallback `'unknown'` handles it
  gracefully; direct raw consumers should widen their switch.
- Existing M37 tests all pass unchanged. The M39 precedence flip
  (non-capable > cadence-zero) is a semantic tightening; no pre-M39
  test exercised the flipped combination.
- `cargo check -p zenoh` native + `wasm32-wasip2 --no-default-features
  --features link-memory`: both clean.
- `scripts/m33-dropnotice-e2e.sh` phase A: expects 33 tests at
  merge time (28 pre-M39 + 3 from M39-gate-audit-integration + 2 from
  this patch) — canary added for patch 0060.

## Files touched

- `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
  — add `OFF_PER_FACE_OVERRIDE_ZERO` constant + widen field doc +
  update module doc with M39 precedence.
- `upstream/zenoh/zenoh/src/net/routing/gateway.rs`
  — rewrite the gate resolver in `new_transport_unicast` to the
  four-way encoding + M39 precedence.
- `upstream/zenoh/zenoh/src/net/routing/dispatcher/tables.rs`
  — add gate-outcome store to the per-face walk in `update_config`
  (M38 site) so live retunes also update the audit counter.
- `upstream/zenoh/zenoh/src/net/tests/regions/dropnotice.rs`
  — 2 new tests at the end of the file.
- `wit/session.wit` — doc-only widening of the
  `drop-notice-gate-stat.outcome` field.
- `crates/zenoh-wasm-npm-package/src/session.ts` — widen
  `DropNoticeGateStat.outcome` union + `outcomeCodeToTag` switch +
  companion doc updates.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — doc-only mention of
  the new value on `RawDropNoticeGateStat`.
- `scripts/m33-dropnotice-e2e.sh` — bump test-count expectation
  from 31 (post-M39-gate-audit-integration) to 33 + add patch 0060
  canary.
