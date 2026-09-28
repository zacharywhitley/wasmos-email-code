---
milestone: M44-dropnotice-remove
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M43-scope-audit
followup_milestones:
summary: |
  Removes the Tegmentum-invented DropNotice extension family per
  M43 scope-audit direction. Deletes 13 upstream patches (0050-0062),
  WIT records + methods (drop-notice-gate-stat, cadence-history-entry,
  the three remote-* fields on put-stats, and the drop-notice-gate-stats
  + drop-notice-cadence-history session methods), Rust + TS wrapper
  surface, DropNotice-only test scripts + examples, and regenerates
  the wasm baseline (session.core3.wasm shrunk 2121549 -> 2097633 bytes,
  -23916 bytes / -1.1%). Historical milestone docs retained as record.
  Live config reload mechanism kept (legitimate downstream primitive
  beyond DropNotice).
---

# Milestone 44 — Remove Tegmentum DropNotice extension family

## Purpose

The M43-scope-audit (`docs/milestone-43-scope-audit.md`, commit `10caee6`)
classified all 173 milestones shipped so far into five buckets and found
that ~25 % of them went to a bespoke Tegmentum DropNotice / remote-router
observability family (patches 0050-0062, wrapper surface
`putStats.remoteDropped`, `Session.dropNoticeGateStats()`,
`Session.dropNoticeCadenceHistory()`, config knob
`observability.dropNoticeCadenceMs`). None of that lives in upstream
Zenoh 1.9.0 and there is no promised contribution path — carrying it
downstream at the cost of the actual "Full Zenoh for WebAssembly" goal
was the drift the audit called out.

The user's direction after the audit was explicit: **"Deprecate and
remove the DropNotice family. Then start M44 as declare_publisher and
fan out several core-capability milestones in parallel."**

This milestone is the removal.

## What was removed

### Upstream patches (13 files)

- `patches/0050-remote-router-drop-notice.patch` — M33 aggregator + Session-side counters + receiver plumbing
- `patches/0051-dropnotice-oam-wire-delivery.patch` — M34 OAM frame delivery
- `patches/0052-dropnotice-capability-negotiation.patch` — M35 capability negotiation
- `patches/0053-initsyn-supports-drop-notice.patch` — M36 InitSyn `SupportsDropNotice` bit
- `patches/0054-dropnotice-gate-audit-counter.patch` — M37 per-face gate-outcome counter
- `patches/0055-dropnotice-per-task-retune.patch` — M37 per-task retune
- `patches/0056-session-drop-notice-gate-stats.patch` — M38 WIT gate-stats surface
- `patches/0057-dropnotice-per-face-cadence-override.patch` — M38 per-face cadence override map
- `patches/0058-face-dead-code-allow.patch` — M39 dead-code-allow (needed only because 0054 methods went unused)
- `patches/0059-gate-audit-integration-test.patch` — M39 integration test
- `patches/0060-gate-outcome-widen-per-face-override.patch` — M39 four-way widening
- `patches/0061-dropnotice-gate-stats-cadence.patch` — M40 cadence surface on gate stats
- `patches/0062-dropnotice-cadence-history.patch` — M42 per-face cadence-transition history ring

### WIT surface (`wit/session.wit`)

Removed 3 fields from `record put-stats`:
- `remote-dropped: u64`
- `remote-drops-by-reason: drops-by-reason`
- `remote-drop-notice-count: u64`

Removed 2 records entirely:
- `record drop-notice-gate-stat { face-id, outcome, cadence-ms }`
- `record cadence-history-entry { timestamp-ms, cadence-ms }`

Removed 2 methods from `resource session`:
- `drop-notice-gate-stats: func() -> list<drop-notice-gate-stat>`
- `drop-notice-cadence-history: func(face-id: u64) -> list<cadence-history-entry>`

### Rust wrapper (`crates/zenoh-wasm-session-component/src/lib.rs`)

- Dropped `WitCadenceHistoryEntry` and `WitDropNoticeGateStat` bindings imports.
- Rewrote the `put_stats` snapshot tuple + `WitPutStats` construction to omit
  the three remote-* fields (and the corresponding upstream accessor calls
  `session.remote_drop_count()`, `session.remote_drops_by_reason()`,
  `session.remote_drop_notice_count()`, which no longer exist without patch 0050).
- Removed the two `GuestSession` method impls `drop_notice_gate_stats` and
  `drop_notice_cadence_history` in full (~90 LOC).

### Rust bindings (`crates/zenoh-wasm-session-component/src/bindings.rs`)

Regenerated automatically by `cargo-component` from the trimmed WIT during
`bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh --clean`; the
generated types `WitDropNoticeGateStat`, `WitCadenceHistoryEntry`, and the
`remote_*` fields on `WitPutStats` are simply no longer emitted.

### TS wrapper (`crates/zenoh-wasm-npm-package/src/`)

`raw.ts`:
- Removed `RawDropNoticeGateStat` interface.
- Removed `RawCadenceHistoryEntry` interface.
- Removed `remoteDropped?`, `remoteDropsByReason?`, `remoteDropNoticeCount?` from `RawPutStats`.
- Removed `dropNoticeGateStats?()` and `dropNoticeCadenceHistory?()` from `RawSession`.

`session.ts`:
- Removed exported `DropNoticeGateStat` interface.
- Removed exported `CadenceHistoryEntry` interface.
- Removed the three `remote*` fields from the `PutStats` interface + the wrapper defaults + the `putStats()` body's mapping code.
- Removed private state `warnedNoDropNoticeGateStats` and `warnedNoDropNoticeCadenceHistory`.
- Removed `async dropNoticeGateStats()` method (~30 LOC).
- Removed `async dropNoticeCadenceHistory(faceId)` method (~25 LOC).
- Removed private helper `outcomeCodeToTag(code)` (used only by the two removed methods).

`config.ts`:
- Removed `dropNoticeCadenceMs?: number` from `ObservabilityConfig` interface.
- Removed the corresponding `drop_notice_cadence_ms` re-key sites in
  `serializeConfig` and `serializeConfigUpdate`.
- Trimmed the docstring on `ObservabilityConfig` inside `SessionConfigUpdate` to
  drop the DropNotice bullet.

### Wasm baseline

Regenerated `crates/zenoh-wasm-npm-package/runtime/wasm/*` via
`scripts/regen-runtime.sh --clean`:

| Artifact | Before | After | Delta |
|----------|-------:|------:|------:|
| `session.core.wasm`  |    35 134 |    35 134 |         0 |
| `session.core2.wasm` |     6 872 |     6 872 |         0 |
| `session.core3.wasm` | 2 121 549 | 2 097 633 | **-23 916** (-1.1 %) |
| `session.core4.wasm` |     9 597 |     9 597 |         0 |

`interfaces/zenoh-runtime-session.d.ts` shrunk to omit the two removed
records + the three removed put-stats fields + the two removed session
methods. `.baseline-hash` re-stamped to
`a90610814aeec3bac9f651b7cc787f009189c7283186529a5b61628e17219400`.

### Scripts deleted

- `scripts/m33-dropnotice-e2e.sh` — MVP end-to-end DropNotice test.
- `scripts/m35-stress-probe-e2e.sh` — DropNotice wire-delivery stress probe (pure DropNotice — `remoteDropped > 0n` gate).
- `scripts/m36-throttled-stress-e2e.sh` — throttle wrapper around the M35 DropNotice probe.
- `scripts/m42-drop-notice-gate-stats-e2e.sh` — gate-stats end-to-end.

### Examples deleted

- `crates/zenoh-wasm-npm-package/examples/m33-remote-drop-probe.mjs`
- `crates/zenoh-wasm-npm-package/examples/m35-remote-drop-stress-probe.mjs`
- `crates/zenoh-wasm-npm-package/examples/m42-drop-notice-gate-stats-probe.mjs`

## What was preserved

- **All historical milestone docs** (`docs/milestone-33-dropnotice.md`,
  `docs/milestone-34-dropnotice-wire.md`, `docs/milestone-35-dropnotice-capability.md`,
  `docs/milestone-36-initsyn-bit.md`, `docs/milestone-37-gate-audit.md`,
  `docs/milestone-37-retune-face.md`, `docs/milestone-38-gate-audit-wit.md`,
  `docs/milestone-38-retune-override.md`, `docs/milestone-39-gate-audit-integration.md`,
  `docs/milestone-40-cadence-stats-surface.md`, `docs/milestone-42-face-cadence-history.md`).
  These stay as historical record — the scope-audit already justifies why they were
  built and why they are now removed.
- **Live config reload plumbing** (patches 0043 M28-live-config-hook + 0040 M27-live-config).
  `TablesLock::update_config` is a downstream-invented mechanism but useful beyond
  DropNotice (it's what wires `Session.updateConfig({ observability: { dropsBySubscriberCap: N }})`
  through to a live per-face LRU cap resize). Kept. The one DropNotice-specific
  config field it consumed (`drop_notice_cadence_ms` + `drop_notice_face_cadence_overrides`)
  is gone with the corresponding patches.
- **WebRTC / m19 mesh / Chord / NAT work** — outside the user's DropNotice-removal directive.
- **CI infrastructure** — cross-browser matrix, nightly badges, patch canary sweeps, etc.
- **Core Zenoh milestones (Bucket A of the audit)** — untouched.
- **Non-DropNotice patches 0001-0049** — all still apply cleanly on top of
  upstream `81c6c933b6e41d72a05f04c4442ef57717ddc72b`. Verified by re-applying
  them all in sequence during this removal (46 patches, all clean).

## Verification

- `cargo test -p zenoh --features "test unstable" --lib` — **109 passed, 0 failed**
  (was 146 with the DropNotice patches applied; the ~37-test delta comes from
  M37 gate-audit unit tests, M39 gate-audit integration tests, M39 gate-outcome
  four-way tests, M40 cadence-stats-surface tests, and M42 cadence-history
  ring tests all going away with patches 0054, 0057, 0059, 0060, 0061, 0062).
- `cd upstream/zenoh && cargo check -p zenoh --features "test unstable" --lib` — clean.
- `bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh --clean` — clean.
  Produces new `session.core3.wasm` (2 097 633 bytes, down from 2 121 549), new
  `interfaces/zenoh-runtime-session.d.ts` (168 lines, down from 187), and a fresh
  `.baseline-hash`.
- `cd crates/zenoh-wasm-npm-package && npm run build` — clean.
- Grep for `dropNotice|remoteDrop|CadenceHistoryEntry|DropNoticeGateStat|OAM_DROP_NOTICE`
  under `wit/`, `crates/`, `scripts/` — no live references remain. One
  historical example comment survives in `scripts/regen-milestones-index.mjs`
  (`// milestone-33-dropnotice.md -> M33-dropnotice`) as illustration of the
  filename-to-key rule; not a functional reference.

## Recommendation for the historical DropNotice milestone docs

Three options considered:

1. **Deprecate the front-matter** — bump `status: shipped` to `status: removed`
   or `status: deprecated`. Pro: readers browsing MILESTONES.md immediately see
   the state. Con: adds a new status value the milestone-index generator would
   have to grow support for; a churn beyond scope.
2. **Move to `docs/archive/`** — physically relocate the ~11 DropNotice docs.
   Pro: cleaner primary directory. Con: breaks internal cross-references (the
   docs cite each other by path); the milestone-index generator would need a
   scan-directory tweak; the git history hides the move under the rename.
3. **Leave as-is** — retain the docs verbatim in `docs/`, unchanged. Pro: no
   churn, git blame stays clean, the scope-audit doc already documents the
   rationale for their removal. Con: MILESTONES.md still lists them as
   `status: shipped` — which they were, at the time.

**Chosen: Option 3 (leave as-is).** The scope-audit doc is the anchor for
"these were shipped and then removed"; the individual milestone docs are
historical record. MILESTONES.md gains one new entry (this doc, M44) that
points back to the audit for the "why" and enumerates every deleted artifact
for the "what". A future reader following a MILESTONES link to M33 lands on
a doc describing a feature that no longer exists in the codebase — but the
top of that doc's linked M44 entry, plus the scope-audit doc, tells the
whole story.

Leaving the docs in place also preserves the option to REVIVE the feature
if a real upstream Zenoh RFC lands one day; the design records document
the wire format + capability negotiation + per-face state that a
reimplementation would need.

## Followups (out of scope for M44)

- **M44 as declare_publisher and parallel core-capability fan-out** — per the
  user's direction, next milestones bring back the Bucket A "Publisher /
  Delete / Attachment / Priority / Reliability / Encoding on put" work.
  Sequenced separately, each landing as its own milestone doc.
