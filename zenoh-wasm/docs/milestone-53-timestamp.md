---
milestone: M53-timestamp
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M52-query-reply-options
followup_milestones:
summary: |
  session.new-timestamp() minting HLC timestamps. Read-side only in
  this MVP; passing a caller-supplied timestamp back into put/publisher
  requires parsing (ntp64, zid) into uhlc::Timestamp which needs the
  session's HLC context — deferred to M54.
---
# Milestone 53 — session.new-timestamp

WIT: `record timestamp { ntp64: u64, zid: string }`; new session
method `new-timestamp() -> result<timestamp, session-error>`.

Rust: forwards to upstream `session.new_timestamp()`; encodes NTP64
+ ZID.

TS: `Session.newTimestamp(): Promise<Timestamp>` with feature-detect.
`Timestamp` type exported from index.
