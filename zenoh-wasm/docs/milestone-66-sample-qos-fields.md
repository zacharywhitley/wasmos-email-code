---
milestone: M66-sample-qos-fields
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M65-version-and-admin-constants
followup_milestones:
summary: |
  Sample record gains express + priority + congestion-control
  fields — inbound QoS observation of what the publisher used.
  Complements M47's outbound Publisher-side QoS setters.
---
# Milestone 66 — Sample QoS fields (read side)

WIT: `record sample` gains `express: bool`, `priority: priority`,
`congestion-control: congestion-control`.

Rust: `sample_convert::sample_to_wit` reads upstream
`sample.express()` / `.priority()` / `.congestion_control()`.
Priority + CongestionControl enums map back to WIT variants; the
BlockFirst variant surfaces as `BlockFirst(0)` on the read side
(receiver can't distinguish BlockFirst-timeout from Drop).

TS: `Sample.express?` / `Sample.priority?` / `Sample.congestionControl?`
added (marked optional in TS so older `Sample` producers stay
compatible).
