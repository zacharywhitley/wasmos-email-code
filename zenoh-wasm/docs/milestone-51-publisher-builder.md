---
milestone: M51-publisher-builder
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M50-liveliness
followup_milestones:
summary: |
  Publisher-scoped builder defaults + per-call attachment/encoding
  overrides on Publisher.put/delete. Closes the M44-declare-publisher
  MVP-scope-excluded followup.
---
# Milestone 51 — Publisher builder + per-call options

## Surface

WIT:
- `session.declare-publisher-with-options(key, cc, priority, reliability, express, encoding)` — publisher-scoped defaults
- `publisher.put-with-options(payload, attachment, encoding)` — per-call
- `publisher.delete-with-options(attachment)` — per-call

Rust: `declare_publisher_impl` shared body; `GuestPublisher` extended
with `put_with_options` + `delete_with_options` variants that thread
attachment + encoding through upstream builder.

TS: `Session.declarePublisher(key, options?)` widened to accept the
5 builder options; `Publisher.put(payload, options?)` + `Publisher.delete(options?)`
accept per-call overrides. Both feature-detect against M51 baseline.

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
