---
milestone: M57-locality-on-write
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M56-subscriber-queryable-options
followup_milestones:
summary: |
  allowed-destination on Publisher and get. Complements M56's
  allowed-origin on Subscriber/Queryable — now every Zenoh
  Locality knob is exposed. Add-only widening of existing
  put-with-options / get-with-options / declare-publisher-with-options
  signatures.
---
# Milestone 57 — allowed-destination on Publisher + get

WIT: added `allowed-destination: option<locality>` param to:
- `declare-publisher-with-options`
- `get-with-options`

Rust: threaded through `declare_publisher_impl` + `get_impl` via
`builder.allowed_destination(_)`.

TS: extended options bags with `allowedDestination` field.

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
