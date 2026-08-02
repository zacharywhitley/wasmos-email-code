---
milestone: M59-session-identity-and-keyexpr
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M58-reply-error-record
followup_milestones:
summary: |
  session.zid + session.is-closed + declare-keyexpr — the last of
  the Zenoh 1.9.0 Session methods not yet exposed on the wasm target.
  session.is-closed exposed at the WIT level (already had a Rust
  is_closed inherent method); declare-keyexpr pre-warms the compiled
  KE cache.
---
# Milestone 59 — session.zid + is-closed + declare-keyexpr

WIT: three new methods on the session resource:
- `zid() -> result<string, session-error>`
- `is-closed() -> bool`
- `declare-keyexpr(key-expr: string) -> result<string, session-error>`

Rust: three thin forwarders on GuestSession — `zid()`, `is_closed()`,
`declare_keyexpr()`.

TS: `Session.zid()` + `Session.declareKeyexpr()` wrapper methods
(both async — they call into wasm even though the operations are
synchronous upstream).

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
