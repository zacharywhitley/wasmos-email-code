---
milestone: M49-get-with-options
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M48-session-info
followup_milestones:
summary: |
  `session.get-with-options` with full builder surface — target,
  timeout, attachment, priority, congestion-control, express,
  encoding. Adds `query-target` enum. Second-tier item from M43
  scope-audit closed.
---
# Milestone 49 — get-with-options

Ships `session.get-with-options` mirroring the upstream
`SessionGetBuilder` option surface. Same additive-params pattern as
M47's `put-with-options`.

WIT: new `enum query-target { best-matching, all, all-complete }`
plus `get-with-options` alongside the plain `get` (unchanged).

Rust: `get_impl` shared body invoked from both `get` and
`get_with_options`. New `wit_query_target_to_upstream` mapper.

TS: `RawQueryTarget` union type + `Session.getWithOptions(sel, payload,
options)` wrapper with feature-detect.

Verification: cargo component check + npm build + regen-runtime.sh
all clean.
