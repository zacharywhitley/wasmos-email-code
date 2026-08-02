---
milestone: M56-subscriber-queryable-options
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M55-keyexpr-helpers
followup_milestones:
summary: |
  subscribe-with-options + declare-queryable-with-options. Adds
  Locality enum (SessionLocal/Remote/Any). Queryable gains `complete`
  builder option (for AllComplete query-target routing). Subscriber
  gains `allowed_origin`.
---
# Milestone 56 — Subscriber + Queryable builder options

WIT: enum `locality { session-local, remote, any }`; two new methods
- `subscribe-with-options(key, allowed-origin)`
- `declare-queryable-with-options(key, complete, allowed-origin)`

Rust: `subscribe_impl` + `declare_queryable_impl` shared bodies.
`wit_locality_to_upstream` mapper.

TS: `Session.subscribe(key, opts?)` widened with `allowedOrigin`;
`Session.declareQueryable(key, opts?)` widened with `complete` +
`allowedOrigin`.

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
