---
milestone: M39-dead-code-audit
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0058-face-dead-code-allow.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-retune-face
  - M38-combined-stack-verify
followup_milestones:
summary: |
  Resolves the four `dead_code` warnings the M38-combined-stack-verify
  build surfaced on the Face-side DropNotice API — `install_drop_notice_handler`,
  `clear_drop_notice_handler`, `emit_drop_notice`, and
  `clear_drop_notice_delivery`. Patch 0055 (M37-retune-face) moved the
  internal call-sites off Face and onto FaceState so the M37 background
  flush task can hold only `Weak<FaceState>`; that left the Face-side
  variants with no non-test callers, which the compiler reports as
  dead. This milestone chooses the annotation approach (Approach A of
  the two M38 recommended): each of the four methods now carries an
  `#[allow(dead_code)]` plus a one-line comment naming the retention
  reason (external-plugin API preservation) and the M33/M34 test
  callers that keep them alive in the test-features build. The build
  goes from 2 warnings to 1 (the pre-existing
  `Gateway::new_transport_unicast_wrapped` warning is untouched); the
  full 137/137 lib test-suite is unchanged; wasm32-wasip2 check is
  clean.
---
# Milestone 39 — Dead-code audit for the Face-side DropNotice surface

Status: **shipped**. Closes the M38-combined-stack-verify landing
doc's §M39-followup item:

> Rebased composition surfaces `dead_code` warnings on
> `Face::emit_drop_notice` / `install_drop_notice_handler` /
> `clear_drop_notice_handler` / `clear_drop_notice_delivery`. All
> four remain public API for test callers; needs a decision
> (explicit `#[allow]` or move usages into a scope the compiler
> sees).

## TL;DR

- **Approach A (chosen)** — `#[allow(dead_code)]` on each of the
  four methods, with a comment naming the retention reason and the
  test callers that keep the method alive at the source-file level.
- Patch **0058** (`patches/0058-face-dead-code-allow.patch`) — the
  smallest possible diff: 4 attributes + 4 comments added, zero code
  moved, zero behaviour change.
- Build (native `cargo build -p zenoh --features "test unstable"
  --lib`) drops from **2 warnings to 1** — the pre-existing
  `Gateway::new_transport_unicast_wrapped` warning is untouched.
- Lib test-suite unchanged: **137/137 passing**.
- wasm32-wasip2 check (`cargo check --target wasm32-wasip2
  --no-default-features --features link-memory`) clean.

## Why these methods went dead

The M38-combined-stack-verify landing doc records that patch 0055
(M37-retune-face) moved `emit_drop_notice` and
`try_schedule_drop_notice_oam` from `Face` to `FaceState`. The
motivation was concurrency-shape, not visibility: the M37 background
flush task is spawned from `TablesLock::update_config` where only
`Arc<FaceState>` is in scope (not `Arc<TablesLock>`, so not `Face`),
so the task needs a `Weak<FaceState>` upgrade path — not a
`WeakFace`. Two parallel `emit_drop_notice` implementations would
duplicate the M33 aggregator snapshot + M34 OAM schedule; moving the
implementation onto `FaceState` and turning `Face::emit_drop_notice`
into a one-line delegate collapsed the duplication.

The delegate preserved the public `Face::emit_drop_notice` symbol so
test callers that already had a `Face` in hand (which is where the
M33/M34 tests live — see the callers list below) kept working
without churn. But the compiler's `dead_code` lint on `impl Face`
inspects only NON-test-feature callers: the M33/M34 dropnotice tests
live under the `test` feature gate (`net/tests/regions/dropnotice.rs`
is compiled in only when `--features test` is passed), so the
compiler correctly reports "no non-test caller of Face::emit_drop_notice
exists". Same story for the three sibling methods.

`Face::install_drop_notice_delivery` (the receive-side install path)
is the one method in the family that does have an in-tree caller
outside tests — it's called from `DeMux::handle_message` at the OAM
demux site — so the compiler doesn't flag it. The four flagged
methods are the four that are literally test-only in the current
source tree, plus the recommendation to keep them public for
downstream plugin consumers.

## Decision: Approach A vs Approach B

The M38 landing doc offered two acceptable resolutions:

**Approach A (chosen).** `#[allow(dead_code)]` on each method,
paired with a comment that names the test caller(s) and the
retention reason. Two-line change per method (attribute +
comment). Preserves the "public API for external plugins" contract
without moving any code. Simplest, and it's the same pattern already
used elsewhere in the crate (grep `#[allow(dead_code)]` under
`zenoh/src/` — non-zero occurrences on methods that mirror this
"test-callable + plugin-callable" shape).

**Approach B (rejected).** Gate the methods under `#[cfg(any(test,
feature = "test"))]`. Would silence the warning by removing the
methods from the non-test cfg, but breaks the "callable from an
external plugin" story: any downstream `zenoh-plugin-*` crate that
tried to invoke `face.emit_drop_notice()` would fail to link on a
non-test build. The upstream `plugins/zenoh-plugin-*` crates don't
currently invoke this surface (grepped `plugins/` under the
submodule — no hits), but the wrapper's WIT-exposed observability
API story does depend on being able to reach the M33/M34/M37/M38
send-side aggregate from a plugin-shaped shim. Approach A doesn't
foreclose that path; Approach B would.

## The patch

Patch 0058 (`patches/0058-face-dead-code-allow.patch`) applies four
identical-shape hunks to `zenoh/src/net/routing/dispatcher/face.rs`
— one per flagged method. Each hunk inserts:

```rust
// Patch 0058 (M39-dead-code-audit): Retained for external plugin API;
// internal callers moved to FaceState in patch 0055 (M37-retune-face).
// Kept-alive by dropnotice.rs integration tests at lines <N>, <N>, ...
#[allow(dead_code)]
```

immediately above the `pub fn <method>(...)` signature (after the
existing doc-comment block, before the attribute-less signature).
The comment names the specific test callers so a future reader can
verify at a glance that the retention story is still real (a caller
list line-number staleness would be caught by the next `M39-dead-code-audit`
follow-up if a test is removed).

Test-caller inventory as of patch 0058 apply time:

| Method                            | Callers in `net/tests/regions/dropnotice.rs`                    |
|-----------------------------------|-----------------------------------------------------------------|
| `install_drop_notice_handler`     | lines 117, 273, 330, 339, 391                                   |
| `clear_drop_notice_handler`       | line 392 (in `clear_handler_stops_delivery_but_preserves_counters`) |
| `emit_drop_notice`                | lines 158, 223, 281, 342, 397, 584, 627                         |
| `clear_drop_notice_delivery`      | none in tree — retained purely for plugin-API symmetry with `install_drop_notice_delivery` and `clear_drop_notice_handler` |

The `clear_drop_notice_delivery` row is deliberately "none in tree":
the receive-side Session-close path in
`Session::drop_notice_delivery_hook` (patch 0051) relies on the Weak
upgrade returning None once the owning strong Arc drops, so the
explicit "clear" fast-path is unused inside zenoh today. It's kept
public for symmetry with `install_drop_notice_delivery` and for
downstream plugins that might want explicit teardown (e.g. a
plugin that holds a strong Arc across face lifetime and needs to
release the Weak allocation before its face's Drop runs). The
comment on that fourth method spells this out.

## Verification transcript

Fresh worktree of `tegmentum/zenoh-wasm` at main tip `8ac8065`,
upstream Zenoh 1.9.0 submodule pinned at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b`. Full 57-patch chain
applied to the submodule, then patch 0058 applied on top.

### Build (before → after)

Before patch 0058:

```
$ cargo build -p zenoh --features "test unstable" --lib
warning: methods `install_drop_notice_handler`, `clear_drop_notice_handler`, `emit_drop_notice`, and `clear_drop_notice_delivery` are never used
   --> zenoh/src/net/routing/dispatcher/face.rs:1568:12
    ...
warning: method `new_transport_unicast_wrapped` is never used
   --> zenoh/src/net/routing/gateway.rs:574:19
    ...
warning: `zenoh` (lib) generated 2 warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 47.9s
```

After patch 0058:

```
$ cargo build -p zenoh --features "test unstable" --lib
warning: method `new_transport_unicast_wrapped` is never used
   --> zenoh/src/net/routing/gateway.rs:574:19
    ...
warning: `zenoh` (lib) generated 1 warning
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.8s
```

The remaining `new_transport_unicast_wrapped` warning is
pre-existing and outside the scope of this milestone (it lives on
`impl Gateway` and predates the M33 dropnotice chain — see M30 /
M31 landing docs for the dropnotice pipeline design that
deliberately holds that method for a future `Wrapper::open`-flow
integration).

### Test-suite

```
$ cargo test -p zenoh --features "test unstable" --lib
    ...
test result: ok. 137 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.01s
```

Matches the M38 baseline (M38-combined-stack-verify was 133/133;
the difference to 137 is patches 0056 + 0057 added between the M38
verification date and this milestone — 4 additional dropnotice
tests from M38-retune-override). Zero test change from patch 0058:
the annotation is pure metadata on the compiler.

### wasm32-wasip2 check

```
$ cargo check -p zenoh --target wasm32-wasip2 \
    --no-default-features --features link-memory
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 24.8s
```

Clean. No dead-code warning on wasm either — the annotation covers
both cfg targets.

### Canary block in `scripts/m33-dropnotice-e2e.sh`

Additive canary added: the script now checks that patch 0058's
`M39-dead-code-audit` comment literal is present in
`face.rs`. Grep target chosen to be stable across future patch
edits: the tag `M39-dead-code-audit` appears in each of the four
inserted comment blocks, so a single grep-count of `>= 4` is a
robust apply-detected signal.

## Coordination notes

- M39-gate-audit-integration was slotted parallel with this
  milestone for patch slot 0058. Coordination: this milestone
  claimed slot 0058 first; the parallel milestone will take slot
  0059. The two patches are compositionally orthogonal (patch 0058
  touches only Face-side comment+attribute lines; patch 0059 will
  touch DropNotice gate-audit reporting sites downstream of the
  M37-gate-audit atomic).
- M39-gate-outcome-widen (planned for slot 0060+) will touch
  `face.rs`. This milestone lands FIRST — that milestone's diff
  will pick up the `#[allow(dead_code)]` annotation from patch 0058
  as context. No coordination collision expected because slot 0060
  is later in the stack.

## Followup pointers

None. The dead_code lint is resolved on the four flagged methods.
If a fifth method goes dead in a future refactor (e.g., the
delegate-through-FaceState shape gets pushed further and
`Face::install_drop_notice_delivery` also loses its DeMux caller),
a mini-M39 pattern-repeat is the recommended shape: add the same
`#[allow(dead_code)]` + retention comment, cite the caller
inventory, ship.

If Approach B (`#[cfg(any(test, feature = "test"))]`) becomes
attractive later — for example, if the wrapper's plugin-shaped
observability shim moves to a different reachability path that
doesn't need Face-side entry — a `M40-dead-code-scope-audit` could
re-open the decision. The retention comments on patch 0058 spell
out the "external plugin API" reason so the re-open review has the
context inline.
