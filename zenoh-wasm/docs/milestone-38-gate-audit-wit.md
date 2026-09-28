---
milestone: M38-gate-audit-wit
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0056-session-drop-notice-gate-stats.patch
scripts:
examples:
prerequisite_milestones:
  - M37-gate-audit
followup_milestones:
summary: |
  WIT + JS surface for the M37 tri-state DropNotice gate-outcome
  counter. Adds `Session::drop_notice_gate_stats() -> Vec<(u64, u64)>`
  on the upstream Session (patch 0056), plus a `drop-notice-gate-stat`
  record on the wasm session interface and a
  `Session.dropNoticeGateStats(): Promise<DropNoticeGateStat[]>`
  wrapper method that projects the raw u64 outcome to
  `'on-capable' | 'off-non-capable' | 'off-cadence-zero'`. Read-only,
  no wire-protocol change, additive across all surfaces.
---
# Milestone 38 — gate-audit-wit: WIT surface for DropNotice gate-outcome stats

## Origin

M37-gate-audit (patch 0054) shipped a per-face
`FaceState::drop_notice_gate_outcome: Arc<AtomicU64>` recording the
outcome of the M35/M36 wire-flush gate at
`Gateway::new_transport_unicast` registration time. Encoding:

- `0 = ON_CAPABLE` — cadence Some ∧ peer capable → task spawned
- `1 = OFF_NON_CAPABLE` — cadence Some, peer not capable → suppressed
- `2 = OFF_CADENCE_ZERO` — operator disabled emit → suppressed

That patch shipped ONLY the Rust accessor path
(`face.state.drop_notice_gate_outcome.load(Ordering::Relaxed)`) and
deferred the wasm/browser surface to a followup. M38-gate-audit-wit
ships that followup.

## Design

### Upstream — patch 0056

`zenoh/src/api/session.rs` gains one accessor:

```rust
pub fn drop_notice_gate_stats(&self) -> Vec<(u64, u64)>
```

Walks `TablesData::faces`, does one `AtomicU64::load(Relaxed)` per
face under a short read-lock on `TablesLock::tables`, returns
`(face_id, outcome)` pairs sorted by `face_id` for stable
diagnostic-diff ordering. Mirrors the shape of sibling M18/M20/M33
observability accessors — plain tuples, projection to labelled
shape happens at the wrapper.

Fallback behavior:
- Closed session → `Vec::new()` (matches wasm wrapper's
  `putStats()` shape — polling loops survive teardown without a
  special-case branch)
- Non-static Runtime (plugin-style session) → `Vec::new()` (safe:
  the wasm surface only builds `Runtime`-backed sessions)
- Poisoned lock → `Vec::new()` (does not propagate panic through
  the WIT boundary)

### WIT surface

New record on the `session` interface:

```wit
record drop-notice-gate-stat {
    face-id: u64,
    outcome: u8,
}
```

`u8` narrows the tri-state at the ABI boundary; wrapper defensively
clamps values above `u8::MAX` for forward-compat with a
hypothetical future upstream widening.

New method on the `session` resource, conceptually member of the
`observability.*` family alongside `put-stats` and `update-config`:

```wit
drop-notice-gate-stats: func() -> list<drop-notice-gate-stat>
```

### JS/TS wrapper

- `RawDropNoticeGateStat { faceId: bigint; outcome: number }`
  on the raw layer.
- `DropNoticeGateStat { faceId; outcome: 'on-capable' | 'off-non-capable' | 'off-cadence-zero' | 'unknown'; outcomeCode: number }`
  on the wrapper layer.
- `outcomeCodeToTag` mapper for the projection; `unknown` guards
  against future encoding widenings.
- `Session.dropNoticeGateStats(): Promise<DropNoticeGateStat[]>`
  with the same warn-once-fallback shape as `putStats` and
  `updateConfig` (empty array + one console.warn on a raw runtime
  that predates the method).

## Backward compatibility

- Zero wire-protocol change (router-internal state only).
- Additive on Rust, WIT, and JS surfaces — a pre-M38 raw runtime
  keeps working; `Session.dropNoticeGateStats()` degrades to an
  empty array with a warn-once.

## Verification (partial)

- npm build (`tsc -p tsconfig.json`): clean.
- `cargo check -p zenoh` native + wasm32-wasip2: verified clean in
  the originating worktree per patch 0056 header note.
- `cargo test -p zenoh --features "test unstable" --lib`: agent
  reported 129/129 in its worktree (accessor-only patch adds no
  new tests; test count unchanged from M37 baseline).

## Merge-time note

Agent M38-gate-audit-wit hit the session API limit before
committing. All source changes (WIT, bindings.rs, lib.rs, raw.ts,
session.ts) and patch file 0056 were completed and written to
disk in the agent's worktree. Merge coordinator (this pass) copied
the WIP into main, ran the npm build (clean), wrote this landing
doc, regenerated `docs/MILESTONES.md`, and committed.

## M39 followup

- **Integration test** correlating router-side truth vs wasm-side
  `Session.dropNoticeGateStats()` load. The agent brief called for
  this; the agent died before writing it. A small Rust integration
  test in `regions/dropnotice.rs` that spawns two faces (one
  capable, one not, one with cadence 0) and reads the stats via
  the raw Session API would close the loop. ~50 LOC.
- **Per-face cadence override map** — still open from M37
  M38-followup; retune-override agent died before completing.

## Deliverables

- `patches/0056-session-drop-notice-gate-stats.patch` — upstream
  Session accessor.
- `wit/session.wit` — record + method additions (~80 lines).
- `crates/zenoh-wasm-session-component/src/bindings.rs` —
  regenerated from WIT.
- `crates/zenoh-wasm-session-component/src/lib.rs` — GuestSession
  adaptor with outcome clamp.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — raw layer type.
- `crates/zenoh-wasm-npm-package/src/session.ts` — wrapper method
  + `outcomeCodeToTag`.
- `docs/milestone-38-gate-audit-wit.md` — this landing doc.
- `docs/MILESTONES.md` — regenerated.
