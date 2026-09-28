---
milestone: M39-gate-audit-integration
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0059-gate-audit-integration-test.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-gate-audit
  - M38-gate-audit-wit
followup_milestones:
summary: |
  Rust integration tests that close the loop between the M37 per-face
  `FaceState::drop_notice_gate_outcome` atomic (router-side truth)
  and the M38 wasm-facing `Session::drop_notice_gate_stats()` accessor
  (wasm-side snapshot). Adds three tests to
  `net::tests::regions::dropnotice`: a 3-face correlation test
  covering every tri-state bucket, a sort-by-face-id contract test,
  and a closed-session `Vec::new()` fallback test. Tests-only patch —
  zero production code change.
---
# Milestone 39 — gate-audit-integration: close the loop on M37+M38

## Origin

M37-gate-audit (patch 0054) shipped a per-face
`FaceState::drop_notice_gate_outcome: Arc<AtomicU64>` recording the
outcome of the M35/M36 wire-flush gate at `Gateway::new_transport_
unicast` registration time. Three encoded values:

- `0 = ON_CAPABLE` — cadence Some ∧ peer capable → task spawned
- `1 = OFF_NON_CAPABLE` — cadence Some, peer not capable → suppressed
- `2 = OFF_CADENCE_ZERO` — operator disabled emit → suppressed

M38-gate-audit-wit (patch 0056) shipped the wasm-facing accessor:

```rust
pub fn drop_notice_gate_stats(&self) -> Vec<(u64, u64)>
```

on `Session`, walking `TablesData::faces` under a short read-lock and
returning `(face_id, outcome)` pairs sorted by `face_id` for stable
diagnostic-diff ordering, with an empty-`Vec` fallback on closed
session.

Both patches shipped clean, but neither included an **integration
test correlating router-side truth vs wasm-side snapshot**. The
M38-gate-audit-wit landing doc's M39-followup called this out
explicitly:

> Integration test correlating router-side truth vs wasm-side
> `Session.dropNoticeGateStats()` load. The agent brief called for
> this; the agent died before writing it. A small Rust integration
> test in `regions/dropnotice.rs` that spawns two faces (one
> capable, one not, one with cadence 0) and reads the stats via
> the raw Session API would close the loop. ~50 LOC.

M39-gate-audit-integration is that follow-up. It adds three tests
to `net::tests::regions::dropnotice`.

## Test surface

### `m39_gate_stats_correlates_router_truth`

Builds a 3-face topology covering every tri-state bucket:

| Face | Peer capability | Cadence path                     | Outcome              |
| :--- | :-------------- | :------------------------------- | :------------------- |
| A    | `true`          | Runtime default (250ms)          | `ON_CAPABLE` (0)     |
| B    | `false`         | Runtime default (250ms)          | `OFF_NON_CAPABLE` (1)|
| C    | `true`          | Per-face override, `cadence = 0` | `OFF_CADENCE_ZERO` (2)|

The M38-retune-override map (patch 0057) makes the tri-state coverage
possible in a single test run. `HarnessBuilder::drop_notice_cadence_
ms(Some(0))` would clamp EVERY face to `OFF_CADENCE_ZERO` and prevent
covering the `ON_CAPABLE` / `OFF_NON_CAPABLE` arms in the same run;
the per-face override keyed on `face.state.zid` scopes the disable
to face C alone.

The test:

1. Reads each face's atomic directly via
   `face.state.drop_notice_gate_outcome.load(Ordering::Relaxed)` —
   this is the **router-side truth**.
2. Constructs a real `crate::api::session::Session` on the harness's
   underlying `Runtime` via
   `Session::init(runtime.clone().into(), vec![], vec![]).wait()`.
3. Invokes `session.drop_notice_gate_stats()` — the wasm-facing
   accessor patch 0056 shipped.
4. Asserts the returned list contains each face's `(id, outcome)`
   tuple — not equality on the full list, because constructing a
   Session on the runtime registers one extra LOCAL face (the
   session's own primitives face) that carries the initialiser
   `OFF_CADENCE_ZERO` value.
5. Also asserts the snapshot is monotonically sorted by `face_id`
   (patch 0056 sort contract).

### `m39_gate_stats_sorted_by_face_id`

Registers five faces alternating between two subregions (to defeat
any incidental HashMap iteration order that happens to sort
correctly by luck), calls the accessor, asserts the returned list
is monotonically non-decreasing by face id, and asserts every id
appears at most once.

The uniqueness invariant is structurally guaranteed by the accessor
iterating a `HashMap<FaceId, Arc<FaceState>>` — but locking it in
here catches any future refactor that widens the walk (e.g., a
multimap, a per-shard face table, or a snapshot from a compound
data structure).

### `m39_gate_stats_returns_empty_on_closed_session`

Opens a self-contained session via `session::open(Config::default())`
(no harness plumbing needed), verifies the pre-close snapshot is
non-empty (the session's own local face is present), closes the
session via `session.close().await`, verifies `session.is_closed()`
returns `true`, then verifies the post-close snapshot is
`Vec::new()`.

Locks in the patch 0056 fallback contract that diagnostic polling
loops depend on to survive teardown without a special-case error
branch — mirroring the wasm wrapper's `putStats()` empty-snapshot-
on-closed shape.

## Harness accessor

The correlation test needs to construct a real `Session` on top of
the SAME runtime the harness's `Gateway` wraps — otherwise the
wasm-side accessor would be reading a DIFFERENT `TablesData::faces`
map than the M35/M36 gate populated, and the correlation would be
meaningless.

Patch 0059 adds one tiny helper on the test-only `Harness` struct:

```rust
#[allow(dead_code)]
pub(crate) fn runtime(&self) -> Option<&Runtime> {
    self._runtime.as_ref()
}
```

`pub(crate)` + `#[allow(dead_code)]` — invisible outside the test
module, does not affect any production surface.

## Coverage subtlety

Constructing a Session on the harness's runtime via `Session::init`
registers one extra LOCAL face (the session's own primitives face
from `runtime.new_primitives`). Local faces never traverse
`Gateway::new_transport_unicast`, so that face carries the
`OFF_CADENCE_ZERO` initialiser value (patch 0054's field doc).

The correlation test therefore asserts **membership** of each
`(face_id, outcome)` tuple — not exact list length — so the extra
local face doesn't break the assertion. It's tallied cleanly in the
snapshot's `id -> outcome` map, but its identity is not
enumerated in the assertion loop.

Also: the harness's `.subregions([...])` list must include
`Region::Local` (in addition to whatever `Region::South` variants
the mock faces need). Without it, `Gateway::new_session` panics on
`.unwrap()` at `tables.hats[Region::Local].new_local_face(...)`
when the session's local face tries to register. The M39
correlation test explicitly opts into `Region::Local` in its
subregions list.

## Test-count deltas

| Suite                                    | Before M39 | After M39 |
| :--------------------------------------- | ---------: | --------: |
| `net::tests::regions::dropnotice`        |         28 |        31 |
| `zenoh --lib --features "test unstable"` |        137 |       140 |

Dropnotice suite composition: 5 M33 + 4 M34 + 5 M35 + 3 M36 +
3+4 M37 + 4 M38 + 3 M39 = 31.

## Backward compatibility

- Zero production code change. Every new symbol is test-only:
  `pub(crate)` on the harness accessor, `#[cfg(test)]` on the new
  test functions.
- Zero wire-protocol change (no wire touch at all — the tests read
  atomics and the router's own `TablesData::faces` map).
- `cargo check -p zenoh` native + wasm32-wasip2 both clean.

## Verification

- `cargo test -p zenoh --features "test unstable" --lib` —
  140/140 pass.
- `cargo test -p zenoh --features "test unstable" --lib -- \
  net::tests::regions::dropnotice` — 31/31 pass.
- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml -p zenoh`
  (native aarch64-apple-darwin) — clean.
- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml -p zenoh
  --target wasm32-wasip2 --no-default-features --features link-memory`
  — clean.
- `scripts/m33-dropnotice-e2e.sh` Phase A canary bumped from 28 to
  31; added patch-0059 canary
  (`grep -q "m39_gate_stats_correlates_router_truth" upstream/zenoh/
  zenoh/src/net/tests/regions/dropnotice.rs`).

## Deliverables

- `patches/0059-gate-audit-integration-test.patch` — new tests
  (`m39_gate_stats_correlates_router_truth`,
  `m39_gate_stats_sorted_by_face_id`,
  `m39_gate_stats_returns_empty_on_closed_session`) plus the
  `Harness::runtime()` accessor.
- `docs/milestone-39-gate-audit-integration.md` — this landing doc.
- `scripts/m33-dropnotice-e2e.sh` — patch-0059 canary + test-count
  bump.
- `docs/MILESTONES.md` — regenerated.
