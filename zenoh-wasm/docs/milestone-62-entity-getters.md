---
milestone: M62-entity-getters
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M61-config-read
followup_milestones:
summary: |
  Publisher.keyExpr()/id() + Querier.keyExpr()/id() getters. Mirrors
  upstream Publisher/Querier accessors. EntityGlobalId formatted as
  "zid/eid" string.
---
# Milestone 62 — Publisher + Querier getters

WIT: added `key-expr()` and `id()` methods to `resource publisher`
and `resource querier`.

Rust: forward to upstream `Publisher::key_expr()` / `Publisher::id()`
and `Querier::key_expr()` / `Querier::id()`. `EntityGlobalId` has no
Display impl; format as "zid/eid" manually.

TS: `Publisher.keyExpr()` / `Publisher.id()` + `Querier.keyExpr()` /
`Querier.id()` sync methods.
