---
milestone: M67-matching-listener-stream
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M66-sample-qos-fields
followup_milestones:
summary: |
  MatchingListener resource — streamed matching-status transitions
  on Publisher/Querier. Complements the M54 matching_status snapshot
  with continuous observation via a poll-based fifo channel.
---
# Milestone 67 — MatchingListener stream

WIT: `resource matching-listener { next-status: option<bool>; undeclare }`;
`publisher.declare-matching-listener() -> result<matching-listener, session-error>`;
`querier.declare-matching-listener() -> result<matching-listener, session-error>`.

Rust: `MatchingListenerResource` wraps
`ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>`. Follows
the same poll-based shape as `SubscriptionResource` /
`QueryableResource`.

TS: `MatchingListener` class implements `AsyncIterable<boolean>`;
`Publisher.declareMatchingListener()` + `Querier.declareMatchingListener()`
factory methods.
