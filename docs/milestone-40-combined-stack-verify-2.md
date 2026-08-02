---
milestone: M40-combined-stack-verify-2
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0059-gate-audit-integration-test.patch
  - patches/0060-gate-outcome-widen-per-face-override.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M39-dead-code-audit
  - M39-gate-audit-integration
  - M39-gate-outcome-widen
followup_milestones:
summary: |
  Live combined-stack verification of the three parallel M39 tracks
  (patches 0058 + 0059 + 0060). Path B: two composition defects
  discovered and repaired in place. First — patch 0059's dropnotice.rs
  hunk header declared `+2523,393` new lines but the hunk body added
  395 lines (5 context + 390 added), so git-apply silently truncated
  the last two additions (`);` and `}`) and produced a syntactically
  broken `m39_gate_stats_returns_empty_on_closed_session` function
  that ended at `        post,`. Second — patch 0060's dropnotice.rs
  hunk was authored against the pre-M39-gate-audit-integration file
  tail (appended after `m38_override_respects_m36_peer_gate` at line
  2525), which no longer matches once patch 0059 appends three tests
  after that function. Both are ordering-only textual defects; zero
  Rust semantics changed by the repair. Rebased hunk headers fix
  patch 0059 (`+2523,393` → `+2523,395`) and patch 0060 (`-2525,3
  +2525,207` → `-2915,3 +2915,207` retargeted onto the tail of the
  M39-gate-audit-integration test region). Composed 59-patch chain
  now produces 33/33 dropnotice + 142/142 full-lib + clean wasm32-
  wasip2 check + clean npm build.
---
# Milestone 40 — Combined-stack verification of the parallel M39 tracks

Status: **shipped** (Path B — repaired two ordering defects in
patches 0059 and 0060). Closes the M39-dead-code-audit /
M39-gate-audit-integration / M39-gate-outcome-widen coordination
gap:

> None of this has been observed live. `scripts/m33-dropnotice-e2e.sh`
> phase-A assertion was manually merged to expect 33 tests but never
> observed live post-merge.

This milestone is analogous to M38-combined-stack-verify (which
rebased patch 0055 atop 0054). Three parallel M39 tracks each landed
into main from isolated worktrees; the merge coordinator renumbered
them to 0058/0059/0060 at cherry-pick time and updated patch 0059's
Face C assertion in-place from `OFF_CADENCE_ZERO` → `OFF_PER_FACE_
OVERRIDE_ZERO` to reflect patch 0060's precedence change. None of
that had ever been observed against the ACTUAL applied stack until
this milestone.

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, fresh worktree
of `tegmentum/zenoh-wasm` at main tip `3948538`, upstream Zenoh
1.9.0 submodule pinned at `81c6c933b6e41d72a05f04c4442ef57717ddc72b`.
Rust stable. Full 59-patch chain applied to the submodule.

## TL;DR (Path B — two conflicts repaired)

- **Patches 0059 and 0060 do NOT compose cleanly** as they landed
  on disk. Two independent defects:
  1. **Patch 0059's dropnotice.rs hunk header undercount.** The
     header declared `@@ -2523,5 +2523,393 @@` but the hunk body
     actually contains 5 context + 390 added = 395 new lines.
     git-apply honours the header count strictly; the last two
     added lines (`+    );` and `+}`) were silently truncated,
     leaving `m39_gate_stats_returns_empty_on_closed_session`
     without its closing `);` + `}`. The file compiled up to
     `        post,` at line 2915 with no function terminator —
     any subsequent hunk trying to append to the file tail sees
     unexpected content, and the file itself is syntactically
     invalid Rust.
  2. **Patch 0060's dropnotice.rs hunk targets the pre-M39-gate-
     audit-integration file tail.** Header `@@ -2525,3 +2525,207
     @@ fn m38_override_respects_m36_peer_gate() {` with 3 context
     lines (`oams.len(), );, }`) matching the end of
     m38_override_respects_m36_peer_gate at line 2527. After
     patch 0059 lands, those lines are still at the same offsets
     — but now they're followed by 388 new lines of M39
     integration tests. The `+` additions patch 0060 wants to
     splice in must land AFTER 0059's three tests, not after
     m38_override_respects_m36_peer_gate.
- **Rebase (this milestone's deliverable):**
  - Patch 0059 hunk header count corrected: `+2523,393` →
    `+2523,395`. Zero body change. Restores the truncated
    `);` + `}` at the end of the file.
  - Patch 0060 hunk header + first 3 context lines retargeted
    from `-2525,3 +2525,207 @@ fn m38_override_respects_m36_peer_
    gate() {` (with context `oams.len(), );, }`) to `-2915,3
    +2915,207 @@ fn m39_gate_stats_returns_empty_on_closed_
    session() {` (with context `post, );, }`) — the tail of the
    m39_gate_stats_returns_empty_on_closed_session function that
    patch 0059 (now correctly ending with `);` + `}`) appends.
    Zero body change.
  - **Non-dropnotice hunks in 0060 (face.rs, tables.rs,
    gateway.rs) apply cleanly on top of 0058+0059 with only
    line-offset shifts.** No code semantics change.
- **Composed suite passes 33/33** on dropnotice: 5 M33 + 4 M34 +
  5 M35 + 3 M36 + 3+4 M37 + 4 M38 + 3+2 M39.
- **Full `zenoh --lib --features "test unstable"` passes 142/142**:
  137 baseline + 3 M39-gate-audit-integration + 2 M39-gate-outcome-
  widen + 0 M39-dead-code-audit = 142.
- **`scripts/m33-dropnotice-e2e.sh` phase A asserts 33 tests and
  passes.**
- **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory` is clean.**
- **`crates/zenoh-wasm-npm-package && npm run build` clean.**

## The defects

### Defect 1 — patch 0059 hunk header undercount

Unified-diff hunk headers have the shape `@@ -old_start,old_count
+new_start,new_count @@`. `git apply` honours the count strictly:
it will emit exactly `new_count` output lines for that hunk.
Patch 0059's dropnotice.rs hunk declared:

```
@@ -2523,5 +2523,393 @@
```

The hunk body actually contains:
- 5 context lines (start with a single space, unchanged in old + new).
- 390 added lines (start with `+`).
- 0 removed lines (start with `-`).

New-file line count in the body: 5 + 390 = **395**. Header says
**393**. Undercount by 2.

git-apply's behaviour on an undercount: it processes lines in
sequence, then STOPS at the header's declared count. The final two
`+` lines — `+    );` and `+}` — never make it into the output
file. Result: `m39_gate_stats_returns_empty_on_closed_session`'s
function body ends abruptly at `        post,` with no `);` closing
the `assert!(` call and no `}` closing the `fn` block.

Compile error surface: the file becomes syntactically invalid Rust
(unclosed `assert!` macro invocation, unterminated function body).
`cargo build` reports errors on the following top-level `//`
comment or `fn` line, not on `        post,` itself. The truncation
is silent from `git apply` — no warning, no error, exit 0.

### Defect 2 — patch 0060 dropnotice.rs hunk positioned pre-0059

Patch 0060's dropnotice.rs hunk was authored on a base where
`m38_override_respects_m36_peer_gate` (line 2450+) was the LAST
function in the file, ending at line 2527. The hunk header:

```
@@ -2525,3 +2525,207 @@ fn m38_override_respects_m36_peer_gate() {
        oams.len(),
    );
}
+
+// ---------------
+// Patch 0058 (M39-gate-outcome-widen) — four-way gate-outcome
+// encoding tests.
...
```

expects to append AFTER `m38_override_respects_m36_peer_gate`.

But patch 0059 lands BEFORE 0060 and appends 3 new test functions
after `m38_override_respects_m36_peer_gate`. So by the time 0060
runs, lines 2525-2527 (`oams.len(), );, }`) are still present but
now they are followed by ~390 lines of new M39 tests (up through
`fn m39_gate_stats_returns_empty_on_closed_session` ending at line
2917). The append-here target is wrong.

`git apply` output:

```
error: patch failed: zenoh/src/net/tests/regions/dropnotice.rs:2525
error: zenoh/src/net/tests/regions/dropnotice.rs: patch does not apply
```

## The rebase

Two textual, semantics-preserving edits. Applied by hand — no
generated tooling changes.

### Fix 1 — patch 0059 hunk header count

```
-@@ -2523,5 +2523,393 @@
+@@ -2523,5 +2523,395 @@
```

One-character change. `+393` → `+395`. Restores the truncated
tail; the file now ends with `        post,\n    );\n}\n` and
`m39_gate_stats_returns_empty_on_closed_session` compiles.

### Fix 2 — patch 0060 dropnotice.rs hunk retarget

```
-@@ -2525,3 +2525,207 @@ fn m38_override_respects_m36_peer_gate() {
-        oams.len(),
+@@ -2915,3 +2915,207 @@ fn m39_gate_stats_returns_empty_on_closed_session() {
+        post,
         );
     }
```

Hunk header retargeted from line 2525 to 2915 (the new EOF once
0059 lands, minus 2 for the closing `);` + `}` context lines).
Context anchor function name updated from
`m38_override_respects_m36_peer_gate` to the actual owning
function `m39_gate_stats_returns_empty_on_closed_session`. First
context line changed from `        oams.len(),` (the trailing arg
to the M38 test's `assert!`) to `        post,` (the trailing arg
to the M39 closed-session test's `assert!`). Zero change to the
207 added lines themselves — same tests, same doc comments, same
constants referenced.

### Composition ordering after the fix

The rebased 0059 + 0060 dropnotice.rs region is, in order:

1. `m38_override_respects_m36_peer_gate` (patch 0057)
2. `m39_gate_stats_correlates_router_truth` (patch 0059)
3. `m39_gate_stats_sorted_by_face_id` (patch 0059)
4. `m39_gate_stats_returns_empty_on_closed_session` (patch 0059)
5. `m39_override_zero_reports_off_per_face_override_zero` (patch 0060)
6. `m39_non_capable_still_wins_over_per_face_override_zero` (patch 0060)

Both banner comments (patch 0059's `Patch 0058 (M39-gate-audit-
integration)` block AND patch 0060's `Patch 0058 (M39-gate-outcome-
widen)` block) are preserved verbatim — the "Patch 0058" wording in
each is a pre-merge draft artifact from when both parallel agents
believed they were claiming slot 0058; the merge coordinator did
NOT rewrite those inside-hunk banner texts, and this milestone
does not rewrite them either. The comment tags remain locally
unique via the `M39-gate-audit-integration` vs `M39-gate-outcome-
widen` differentiator that the canary block in
`scripts/m33-dropnotice-e2e.sh` already grep-checks on.

## Special verification — the merge-time fix to patch 0059's Face C assertion

The task brief called out an additional merge-time edit: patch
0059's Face C assertion in `m39_gate_stats_correlates_router_truth`
was updated in-place from expecting `OFF_CADENCE_ZERO (2)` to
expecting `OFF_PER_FACE_OVERRIDE_ZERO (3)`, because patch 0060's
precedence change made the original assertion wrong.

Verified: patch 0059 (post-M40-rebase) contains BOTH assertion
sites with the `OFF_PER_FACE_OVERRIDE_ZERO` value:

1. Direct atomic load assertion (line ~292 of the patch):
   ```rust
   assert_eq!(
       c_out,
       gate::OFF_PER_FACE_OVERRIDE_ZERO,
       "M39 precondition broken: face C (capable peer + override \
        cadence=0) must resolve to OFF_PER_FACE_OVERRIDE_ZERO (3) \
        under the M39-gate-outcome-widen precedence rule; observed {}",
       c_out,
   );
   ```

2. Correlation-loop tuple assertion (line ~336 of the patch):
   ```rust
   ("C OFF_PER_FACE_OVERRIDE_ZERO", c_id, gate::OFF_PER_FACE_OVERRIDE_ZERO),
   ```

Both use the constant defined in patch 0060's `dispatcher::face::
drop_notice_gate_outcome` module. If patch 0060 did not land, patch
0059 would fail to compile at the correlation test's constant
reference — a healthy fail-early property. The composed stack has
both patches, so the reference resolves and both assertions
enforce the M39 precedence rule.

`m39_gate_stats_correlates_router_truth` passes cleanly under the
composed stack, so the merge coordinator's in-place edit is
correct.

## Verification transcript

Fresh worktree, submodule reset to pristine Zenoh 1.9.0
(`81c6c93`), then the two patch-file edits documented above, then:

```sh
for p in patches/*.patch; do
    git -C upstream/zenoh apply "$PWD/$p" || { echo FAIL $p; break; }
done
```

All 59 patches apply cleanly:

```
$ bash apply-all.sh 2>&1 | tail
[57] OK: patches/0058-face-dead-code-allow.patch
[58] OK: patches/0059-gate-audit-integration-test.patch
[59] OK: patches/0060-gate-outcome-widen-per-face-override.patch
ALL_APPLIED: 59 patches
```

### Build

```
$ cargo build -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
warning: method `new_transport_unicast_wrapped` is never used
   --> zenoh/src/net/routing/gateway.rs:597:19
   ...
warning: `zenoh` (lib) generated 1 warning
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 47.33s
```

One remaining warning: `Gateway::new_transport_unicast_wrapped`.
This is pre-existing and OUT of scope for M39-dead-code-audit
(the M38-combined-stack-verify landing doc and the M39-dead-code-
audit landing doc both note this). The 4 M39-dead-code-audit
targets (`install_drop_notice_handler`, `clear_drop_notice_handler`,
`emit_drop_notice`, `clear_drop_notice_delivery`) are correctly
silenced by patch 0058's `#[allow(dead_code)]` annotations.

### Dropnotice targeted run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml \
    -- net::tests::regions::dropnotice --test-threads=1

running 33 tests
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
test net::tests::regions::dropnotice::m38_live_override_removed_falls_back_to_default ... ok
test net::tests::regions::dropnotice::m38_live_override_retunes_existing_task ... ok
test net::tests::regions::dropnotice::m38_override_applied_at_face_creation ... ok
test net::tests::regions::dropnotice::m38_override_respects_m36_peer_gate ... ok
test net::tests::regions::dropnotice::m39_gate_stats_correlates_router_truth ... ok
test net::tests::regions::dropnotice::m39_gate_stats_returns_empty_on_closed_session ... ok
test net::tests::regions::dropnotice::m39_gate_stats_sorted_by_face_id ... ok
test net::tests::regions::dropnotice::m39_non_capable_still_wins_over_per_face_override_zero ... ok
test net::tests::regions::dropnotice::m39_override_zero_reports_off_per_face_override_zero ... ok
test net::tests::regions::dropnotice::resolve_drop_notice_cadence_table ... ok
test net::tests::regions::dropnotice::session_receiver_end_to_end ... ok
test net::tests::regions::dropnotice::spawn_wire_flush_task_ticks_and_emits_oam ... ok
test net::tests::regions::dropnotice::tables_lock_update_config_retunes_drop_notice_cadence ... ok

test result: ok. 33 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 9.05s
```

Composition: 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3 M37-gate-audit +
4 M37-retune-face + 4 M38-retune-override + 3 M39-gate-audit-
integration + 2 M39-gate-outcome-widen = **33**. All 5 new M39
tests present:

- `m39_gate_stats_correlates_router_truth` (integration)
- `m39_gate_stats_sorted_by_face_id` (integration)
- `m39_gate_stats_returns_empty_on_closed_session` (integration)
- `m39_override_zero_reports_off_per_face_override_zero` (outcome-widen)
- `m39_non_capable_still_wins_over_per_face_override_zero` (outcome-widen)

### Full lib run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
test result: ok. 142 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.00s
```

Matches the arithmetic: 137 baseline (post-M38-retune-override +
M39-dead-code-audit which added 0 tests) + 3 M39-gate-audit-
integration + 2 M39-gate-outcome-widen = **142**.

### E2E phase A

```
$ M33_RUN_PROBE=0 bash scripts/m33-dropnotice-e2e.sh
[m33-e2e] step 1: preflight
  ok: cargo, node, npm, node v22.15.0
  ok: patch 0050 canary present
  ok: patch 0051 canary present
  ok: patch 0052 canary present
  ok: patch 0053 canary present
  ok: patch 0054 canary present
  ok: patch 0055 canary present
  ok: patch 0056 canary present
  ok: patch 0057 canary present
  ok: patch 0058 canary present
  ok: patch 0059 canary present
  ok: patch 0060 canary present
[m33-e2e] step 3: build the npm package
  ok: package built + M33 artifacts present
[m33-e2e] phase A: Rust dropnotice integration tests
[m33-e2e]   --- rust-tests tail ---
test result: ok. 33 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 9.02s
[m33-e2e]   phase A OK (33/33 dropnotice tests passed — 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37 + 4 M38 + 3+2 M39)

m33-dropnotice e2e OK
```

The script's phase-A assertion (`grep -qE "test result: ok\. 33
passed"`) was manually merged at commit `3948538` to expect 33
tests but had never been observed live. This is the first live
pass of that assertion.

### wasm32-wasip2 check

```
$ cargo check -p zenoh --target wasm32-wasip2 \
    --no-default-features --features link-memory \
    --manifest-path upstream/zenoh/Cargo.toml
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 37.07s
```

Clean.

### npm build

```
$ (cd crates/zenoh-wasm-npm-package && npm run build)
> @tegmentum/zenoh-wasm@0.1.0-alpha.2 build
> tsc -p tsconfig.json
```

Clean. The TS-wrapper widening (patch 0060's
`DropNoticeGateStat.outcome` union addition of
`'off-per-face-override-zero'`) type-checks.

## Ledger

| Item                                             | Result                                     |
| ------------------------------------------------ | ------------------------------------------ |
| Patches 0001-0060 apply clean                    | OK (with rebased 0059 + 0060)              |
| `cargo build -p zenoh --lib`                     | OK (1 pre-existing dead-code warning only) |
| M39-dead-code-audit's 4 warnings silenced        | Confirmed                                  |
| Dropnotice suite (33 tests)                      | 33/33                                      |
| Full `zenoh --lib` suite                         | 142/142                                    |
| All 5 new M39 tests present + passing            | Confirmed                                  |
| Face C `OFF_PER_FACE_OVERRIDE_ZERO` assertions   | Both sites correct                         |
| `scripts/m33-dropnotice-e2e.sh` phase A          | PASS                                       |
| `cargo check --target wasm32-wasip2`             | clean                                      |
| `npm run build` in zenoh-wasm-npm-package        | clean                                      |
| Wire-protocol delta                              | zero (all composed patches router-internal or WIT-doc-only) |

## Followup pointers

None. The three parallel M39 tracks are now known to compose
cleanly with the two ordering-only repairs recorded in this
milestone. If a fourth parallel M-track lands in the future
(e.g., a M40-* patch that touches the dropnotice.rs test region),
the same review pattern applies:

- Check the hunk header line-count arithmetic against the actual
  hunk body BEFORE claiming the patch applies cleanly. `git apply`
  is silent on undercounts.
- Rebase any dropnotice.rs test-region-appending hunk to target
  the CURRENT EOF (which will now be after the M39-gate-outcome-
  widen tests, or wherever the latest tail-appending patch left
  it).

A future M41-combined-stack-verify-3 would repeat this drill for
whatever M40+ additions arrive.
