---
milestone: M52-query-reply-options
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M51-publisher-builder
followup_milestones:
summary: |
  Full Query reply option surface — reply-with-options (attachment,
  express, timestamp), reply-del (Delete-sample reply), reply-error-
  with-encoding.
---
# Milestone 52 — Query reply option surface

## Surface

WIT (three new methods on `resource query`):
- `reply-with-options(key, payload, encoding, attachment, priority, cc, express, timestamp-ns)`
- `reply-del(key, attachment)` — Delete-sample reply
- `reply-error-with-encoding(message, encoding)`

Rust: `GuestQuery` extended with matching methods. Note upstream
deprecates ReplyBuilder::priority and ReplyBuilder::congestion_control
(replies always inherit the query's values); those overrides are
accepted at the WIT boundary but silently ignored on the Rust side —
kept in the API for shape parity with put-with-options.

TS: `Query.reply(payload, encoding, options?)` widened; new
`Query.replyDel(options?)`; `Query.replyError(msg, options?)` widened
with encoding.

Verification: cargo component check + npm build + regen-runtime.sh
all clean (deprecation warnings suppressed via `let _ = ...`).
