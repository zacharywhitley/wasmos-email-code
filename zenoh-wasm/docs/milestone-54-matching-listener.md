---
milestone: M54-matching-listener
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M53-timestamp
followup_milestones:
summary: |
  Publisher.matching-status snapshot — returns whether any subscriber
  is currently matched on the publisher's key. Useful for skipping
  expensive payload preparation when nobody's listening. The full
  MatchingListener stream (callback-driven status transitions) is
  deferred to a followup.
---
# Milestone 54 — Publisher matching-status

WIT: `publisher.matching-status: func() -> result<bool, session-error>`.

Rust: `PublisherResource::matching_status` awaits upstream
`publisher.matching_status()` and projects `MatchingStatus.matching()`
to a plain bool.

TS: `Publisher.matchingStatus(): Promise<boolean>` with feature-detect.

Followup (M55+): full `MatchingListener` resource with a poll-based
fifo channel for status transitions — matches Subscription shape,
but requires callback-vs-fifo wiring against `matching_listener_with()`.
