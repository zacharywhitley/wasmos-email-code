---
milestone: M70-integration-probe
date: 2026-08-02
topic: testing
status: shipped
patches:
scripts:
  - scripts/m70-full-surface-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m70-full-surface-probe.mjs
prerequisite_milestones:
  - M68-scope-cleanup
followup_milestones:
summary: |
  Full-surface Node.js integration probe exercising the Zenoh 1.9.0
  wasm-target API shipped M44-M68. 14 phases (A-N) covering session
  lifecycle, put/delete/sample-kind, Publisher + builder options,
  matching status + streamed listener, subscribe-with-options,
  Queryable + Query.reply variants, Querier, Liveliness, get-with-
  options, timestamp round-trip, KeyExpr helpers, version + AdminKe.
---
# Milestone 70 — Full-surface integration probe

## Motivation

M44-M68 shipped 25 milestones covering the Zenoh 1.9.0 wasm-target
public API. TypeScript + Rust + wasm all build clean, but no
automated test exercised the new surfaces end-to-end. This
milestone fills that gap with a single Node.js probe that runs
against a real zenohd.

## What's covered

| Phase | Milestones exercised | What it asserts |
|-------|---------------------|-----------------|
| A     | M48, M59, M61        | session.zid, info(), getConfig |
| B     | M44, M46, M47        | put + putWithOptions (attachment, priority, encoding, express) |
| C     | M45                  | delete + subscribers observe both `kind: 'put'` and `kind: 'delete'` |
| D     | M44, M51             | Publisher declare-with-options + put/delete/put-with-attachment |
| E     | M54                  | Publisher.matchingStatus returns bool |
| F     | M67                  | Publisher.declareMatchingListener + poll |
| G     | M56                  | subscribe with `allowedOrigin: 'any'` |
| H     | M46, M49, M52        | Queryable + Query.reply(payload, encoding, {attachment, express}); get-with-options |
| I     | M60, M62             | Querier declare + get + key_expr + id getters |
| J     | M50                  | Liveliness token + subscriber + get, alive-token enumerated |
| K     | M57                  | get-with-options with `allowedDestination` |
| L     | M53, M68             | new-timestamp round-trip via reply-with-options |
| M     | M55                  | keyexpr is-valid/canonize/intersects/includes |
| N     | M65                  | zenoh-git-version, zenoh-features, AdminKe |

Not covered: scout (M64 deleted in M68), shared memory (upstream
gates for wasm), M22-family internal counters (Tegmentum specific,
removed in M44-dropnotice-remove).

## Usage

```
# Requires a built zenohd
cargo build --release --package zenohd \
    --manifest-path upstream/zenoh/Cargo.toml

# Run the reproducer
./scripts/m70-full-surface-e2e.sh
```

Environment overrides:
- `ZENOH_WS_PORT` — default 7454
- `M70_ZENOHD_BIN` — path to zenohd (default
  `upstream/zenoh/target/release/zenohd`)
- `M70_KEY_ROOT` — key namespace (default `demo/m70`)

## Success line

```
[HH:MM:SS.mmm] m70-full-surface OK: 14 phases passed
```

## Failure mode

Each phase runs in isolation with its own assertion set. First
failure exits 1 with the failing phase name and last 30 lines of
the probe log.

## Deliverables

- `crates/zenoh-wasm-npm-package/examples/m70-full-surface-probe.mjs`
  — the probe itself (~280 LOC)
- `scripts/m70-full-surface-e2e.sh` — reproducer: builds package,
  starts zenohd, runs probe, tears down

## Followup

- Wire into CI (currently manual invocation; the M37/M38 nightly
  matrix could include this once M37-throttled-runs's runbook
  stabilizes)
- Expand to browser target (probe is Node.js-only; browser needs
  the WebSocket connect path + JSPI check)
