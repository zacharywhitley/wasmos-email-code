---
milestone: M60-querier
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M59-session-identity-and-keyexpr
followup_milestones:
summary: |
  Querier resource — Publisher's read-side analog. Caches resolved
  key + query defaults (target, consolidation, timeout, priority,
  cc, express, allowed-destination) so repeat gets on the same key
  skip per-call resolve. Includes matching-status.
---
# Milestone 60 — Querier

WIT: `resource querier { get(payload?), matching-status, undeclare }`;
`session.declare-querier(key, target, consolidation, timeout,
cc, priority, express, allowed-destination)`.

Rust: `QuerierResource` wrapping `zenoh::query::Querier`; per-call
`get()` returns a fresh `ReplyStreamResourceHandle`. Full builder
option surface at declare time (defaults for every issued get).

TS: `Querier` class + `Session.declareQuerier(key, options?)` with
feature-detect.
