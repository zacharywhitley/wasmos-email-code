---
milestone: M38-combined-stack-verify
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0055-dropnotice-per-task-retune.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-gate-audit
  - M37-retune-face
followup_milestones:
summary: |
  Live verification of the composed M37-gate-audit + M37-retune-face
  patch stack (patches 0054 + 0055) — the two parallel M37 tracks were
  each verified in isolation but never against each other before this
  milestone. Rebases patch 0055 atop 0054 to resolve the FaceState
  struct-tail + dropnotice.rs test-region-tail conflicts (both patches
  appended at the same line offsets in the pre-M37 file), producing a
  clean 55-patch chain that composes into a 24/24 dropnotice suite and
  133/133 full lib pass. Zero code semantics changed by the rebase —
  only field ordering (M37 fields cluster after 0054's
  `drop_notice_gate_outcome`) and test-region ordering
  (M37-retune-face tests appended after M37-gate-audit tests).
---
# Milestone 38 — Combined-stack verification of the parallel M37 tracks

Status: **shipped**. Closes the M37-retune-face landing commit's
M38-followup item:

> live verification of the combined patch-0054 + patch-0055 stack
> producing the expected 24/24 test count.

The two parallel M37 tracks — M37-gate-audit (patch 0054) and
M37-retune-face (patch 0055) — were verified independently in
isolated worktrees during their landing runs, but neither had ever
been observed running with the OTHER patch also applied. This
milestone is the first live witness of the composed stack.

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, fresh worktree
of `tegmentum/zenoh-wasm` at main tip `9b295fd`, upstream Zenoh 1.9.0
submodule pinned at `81c6c933b6e41d72a05f04c4442ef57717ddc72b`. Rust
stable. Full 55-patch chain applied to the submodule.

## TL;DR (Path B — conflict resolved)

- **Patches 0054 and 0055 do NOT compose cleanly** as written on
  disk before this milestone. Both patches append at the same line
  offsets in `zenoh/src/net/routing/dispatcher/face.rs`
  (`@@ -769,6 +769`) and
  `zenoh/src/net/tests/regions/dropnotice.rs`
  (`@@ -1465,3 +1465`). `git apply` rejects 0055 with `patch failed:
  face.rs:769` and `patch failed: dropnotice.rs:1465` once 0054 is
  applied.
- **Rebase (this milestone's deliverable):** patch 0055 rewritten to
  place its two new `FaceState` fields
  (`drop_notice_wire_flush_cadence_ms`,
  `peer_supports_drop_notice`) AFTER 0054's
  `drop_notice_gate_outcome` slot, and its 4 M37-retune-face tests
  AFTER 0054's 3 M37-gate-audit tests. Two other file diffs in 0055
  (`gateway.rs`, `tables.rs`) apply cleanly on top of 0054 with only
  line-offset shifts. Zero code semantics changed.
- **Composed suite passes 24/24**: 5 M33 + 4 M34 + 5 M35 + 3 M36 +
  3 M37-gate-audit + 4 M37-retune-face.
- **Full `zenoh --lib --features "test unstable"` passes 133/133**:
  126 baseline + 3 gate-audit + 4 retune-face. Matches the sum of
  the two independent M37 verification counts.
- **`scripts/m33-dropnotice-e2e.sh` phase A asserts 24 tests and
  passes.**
- **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory` is clean.**

## The conflict

Both M37 tracks were drafted against the same post-M36 baseline. Each
track chose the same insertion points for its "additive" changes:

**FaceState struct tail** (`face.rs` around line 769-771):

Both patches add new fields immediately after `drop_notice_delivery:
Arc<Mutex<Option<...>>>`. Original 0054 hunk header
`@@ -769,6 +769,72 @@ pub struct FaceState {` adds
`drop_notice_gate_outcome`. Original 0055 hunk header
`@@ -769,6 +769,53 @@ pub struct FaceState {` adds
`drop_notice_wire_flush_cadence_ms` and `peer_supports_drop_notice`.
Same context lines, same insertion point — `git apply` cannot land
both without a merge.

**FaceStateBuilder::new initialiser tail** (`face.rs` around line 835):

Both patches add new field initialisers to the `FaceStateBuilder(FaceState { ... })` literal
after `drop_notice_delivery: Arc::new(Mutex::new(None)),`. Same
overlap.

**dropnotice.rs test region tail** (`dropnotice.rs` around line 1465):

Both patches append a
`// -------------------------------------------------------------------`
banner + M37 tests after the last M36 test. Same insertion point.

**gateway.rs and tables.rs** — no overlap. 0054 modifies gateway.rs at
line 448+ (the M35/M36 gate-decision block). 0055 modifies gateway.rs
at lines 305 (hoist the transport capability snapshot) and 373-395
(reuse the hoisted snapshot) and tables.rs at line 661+ (per-face
retune walk). Both apply cleanly on top of 0054 with only offset
shifts.

## The rebase

Applied by hand — the rebase is purely textual and semantics-preserving.
Concrete decisions:

1. **Field ordering in `FaceState`.** After the rebase the M37 fields
   cluster together, with the M37-gate-audit slot first
   (matching patch numbering):

   ```rust
   pub(crate) drop_notice_delivery: Arc<Mutex<Option<...>>>,
   pub(crate) drop_notice_gate_outcome: Arc<AtomicU64>,           // patch 0054 (M37-gate-audit)
   pub(crate) drop_notice_wire_flush_cadence_ms: Arc<AtomicU64>,  // patch 0055 (M37-retune-face)
   pub(crate) peer_supports_drop_notice: bool,                     // patch 0055 (M37-retune-face)
   ```

2. **Builder-initialiser ordering** mirrors the struct-field
   ordering.

3. **Test-region ordering.** The rebased 0055 appends its 4
   M37-retune-face tests AFTER the 3 M37-gate-audit tests from
   0054. Both banner comments are preserved verbatim.

4. **`gateway.rs` and `tables.rs`.** No content change from the
   original 0055; the hunk contexts are unchanged by 0054 (which
   only touches a later region of gateway.rs). Only the hunk
   headers shift by the line offset 0054 introduces.

5. **Comment-only edit.** The rebased 0055 commit message adds an
   "M38 rebase note" paragraph explaining that the rebase is
   ordering-only and points at this doc. All other comments are
   unchanged.

The Rust semantics are identical to what the two M37 patches
composed would produce if applied in either order (the field-order
+ test-order + hunk-context differences don't affect runtime
behaviour). The `Arc<AtomicU64>` slot, the setter chain, the
per-face walk in `update_config`, and the 4 test bodies are all
byte-for-byte the original 0055 content.

## Verification transcript

Fresh worktree, submodule reset to pristine 1.9.0 tag, then:

```sh
git apply --directory=upstream/zenoh patches/0001-...patch  # ... 55 patches ...
```

All 55 patches apply cleanly:

```
$ git apply --directory=upstream/zenoh patches/0001-...patch patches/0055-dropnotice-per-task-retune.patch && echo ALL_APPLIED
ALL_APPLIED
```

### Build

```
$ cargo build -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 47.91s
```

Two `dead_code` warnings on `Face::install_drop_notice_handler` /
`clear_drop_notice_handler` / `emit_drop_notice` /
`clear_drop_notice_delivery` (preserved public API surface — used by
test callers) and `Gateway::new_transport_unicast_wrapped` (pre-existing).
No errors.

### Dropnotice targeted run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml \
    -- net::tests::regions::dropnotice --test-threads=1

running 24 tests
test net::tests::regions::dropnotice::clear_handler_stops_delivery_but_preserves_counters ... ok
test net::tests::regions::dropnotice::config_custom_cadence_flows_to_tables_data ... ok
test net::tests::regions::dropnotice::config_zero_cadence_disables_automatic_wire_flush ... ok
test net::tests::regions::dropnotice::demux_delivers_oam_drop_notice_to_hook ... ok
test net::tests::regions::dropnotice::demux_discards_malformed_drop_notice_frame ... ok
test net::tests::regions::dropnotice::emit_after_drops_delivers_notice_and_resets_aggregator ... ok
test net::tests::regions::dropnotice::emit_drop_notice_schedules_oam_on_mux ... ok
test net::tests::regions::dropnotice::handler_upgrade_fails_after_receiver_dropped ... ok
test net::tests::regions::dropnotice::harness_default_cadence_matches_m34_baseline ... ok
test net::tests::regions::dropnotice::install_handler_replaces_previous ... ok
test net::tests::regions::dropnotice::m36_capable_peer_spawns_flush_task ... ok
test net::tests::regions::dropnotice::m36_capable_peer_with_zero_cadence_still_no_spawn ... ok
test net::tests::regions::dropnotice::m36_non_capable_peer_suppresses_spawn ... ok
test net::tests::regions::dropnotice::m37_gate_audit_off_cadence_zero ... ok
test net::tests::regions::dropnotice::m37_gate_audit_off_non_capable ... ok
test net::tests::regions::dropnotice::m37_gate_audit_on_capable ... ok
test net::tests::regions::dropnotice::m37_live_disable_existing_task_exits ... ok
test net::tests::regions::dropnotice::m37_live_enable_from_disabled_spawns_task ... ok
test net::tests::regions::dropnotice::m37_live_enable_respects_m36_peer_gate ... ok
test net::tests::regions::dropnotice::m37_live_retune_existing_task_cadence ... ok
test net::tests::regions::dropnotice::resolve_drop_notice_cadence_table ... ok
test net::tests::regions::dropnotice::session_receiver_end_to_end ... ok
test net::tests::regions::dropnotice::spawn_wire_flush_task_ticks_and_emits_oam ... ok
test net::tests::regions::dropnotice::tables_lock_update_config_retunes_drop_notice_cadence ... ok

test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 6.31s
```

Breakdown: 5 M33 (aggregator + callback + Weak-upgrade + session-end-to-end
+ handler-replace) + 4 M34 (wire-schedule + demux-deliver + demux-discard
+ wire-flush-tick) + 5 M35 (cadence-resolver-table + harness-default +
custom-cadence + zero-cadence-disable + live-update-retune) + 3 M36
(capable spawns + non-capable suppresses + capable + cadence 0 still no
spawn) + 3 M37-gate-audit (ON_CAPABLE + OFF_NON_CAPABLE +
OFF_CADENCE_ZERO arms) + 4 M37-retune-face (live-retune-keeps-task-alive
+ live-disable-task-exits + live-enable-spawns-task + live-enable-respects-M36-gate)
= **24**.

### Full lib run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
test result: ok. 133 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.01s
```

Matches the arithmetic exactly: 126 pre-M37 baseline + 3 M37-gate-audit
+ 4 M37-retune-face = **133**. Neither M37 track independently regressed
any pre-existing test, and the compose does not introduce a spurious
regression either.

### E2E phase A

```
$ M33_RUN_PROBE=0 bash scripts/m33-dropnotice-e2e.sh
[m33-e2e] step 1: preflight
  ok: cargo
  ok: node
  ok: npm
  ok: node v22.15.0
[m33-e2e] step 3: build the npm package
  ok: package built + M33 artifacts present
[m33-e2e] phase A: Rust dropnotice integration tests
[m33-e2e]   --- rust-tests tail ---
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 6.32s
[m33-e2e]   phase A OK (24/24 dropnotice tests passed — 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37)

m33-dropnotice e2e OK
```

The script's phase-A assertion (`grep -qE "test result: ok\. 24 passed"`)
was manually merged at commit `9b295fd` to expect 24 tests but had
never been observed live. This is the first live pass of that
assertion.

### wasm32-wasip2 check

```
$ cargo check -p zenoh --target wasm32-wasip2 \
    --no-default-features --features link-memory \
    --manifest-path upstream/zenoh/Cargo.toml
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 28.51s
```

Clean.

## Ledger

| Item                                     | Result                           |
| ---------------------------------------- | -------------------------------- |
| Patches 0001-0055 apply clean            | OK (with rebased 0055)           |
| `cargo build -p zenoh --lib`             | OK (2 pre-existing dead-code)    |
| Dropnotice suite (24 tests)              | 24/24                            |
| Full `zenoh --lib` suite                 | 133/133                          |
| `scripts/m33-dropnotice-e2e.sh` phase A  | PASS                             |
| `cargo check --target wasm32-wasip2`     | clean                            |
| Wire-protocol delta                      | zero (composed patches are all router-internal) |

## Followup pointers

The verification did not expose any new blockers, but the following
were noticed during the review:

- **M39-face-cadence-per-face.** Both M37 tracks left this in their
  followup lists. The M37-retune-face design record's
  §"Followup — per-face cadence override" is the natural starting
  point.
- **M39-gate-audit-wit.** The M37-gate-audit landing doc's
  §"Wrapper surface" flagged a `session.dropNoticeGateStats()` WIT
  method as an M38-followup. The Rust-side counter is already in
  place (patch 0054); the WIT surface + `session.core3.wasm`
  regeneration is a self-contained M39 unit.
- **M39-dead-code-audit.** The rebased composition surfaces a
  `Face::emit_drop_notice` / `install_drop_notice_handler` /
  `clear_drop_notice_handler` / `clear_drop_notice_delivery`
  dead-code warning. All four remain public API for test callers;
  a future milestone should decide whether to promote them to
  `#[allow(dead_code)]` explicitly or (better) reference them from
  an integration test that lives outside `--lib` scope so the
  compiler stops flagging them.

None of the above blocks anything the parent milestones intended.
