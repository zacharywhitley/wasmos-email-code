---
milestone: M58-reply-error-record
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M57-locality-on-write
followup_milestones:
summary: |
  reply-result variant `err` widened from bare string to
  `reply-err` record carrying payload + encoding + UTF-8 message.
  Consumers can now inspect raw error payload for structured
  errors (JSON, protobuf, etc.) instead of a lossy string.
---
# Milestone 58 — Full reply-error record

WIT: new `record reply-err { payload, encoding, message }`; the
`reply-result::err` variant now carries `reply-err` instead of
bare `string`.

Rust: `sample_convert::reply_to_wit` populates all three fields
from upstream `ReplyError::payload()` + `ReplyError::encoding()`.

TS: `Reply.err` widened from `string` to `ReplyErr { payload,
encoding, message }`. Callers using `reply.err` as a string get
a type error; migrate to `reply.err.message` for the string form
or `reply.err.payload` for the raw bytes.

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
