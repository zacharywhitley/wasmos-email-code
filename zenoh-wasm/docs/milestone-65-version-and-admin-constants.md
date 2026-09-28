---
milestone: M65-version-and-admin-constants
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M64-scout-and-whatami
followup_milestones:
summary: |
  Upstream zenoh version constants (GIT_VERSION, FEATURES) exposed
  via WIT for runtime introspection. Admin space KE_ constants
  (AT, ADV_PREFIX, PUB, SUB, EMPTY, STAR, STARSTAR) as a TS-only
  frozen const object for admin space query composition.
---
# Milestone 65 — Version + Admin KE constants

WIT: two new top-level functions on session interface:
- `zenoh-git-version() -> string`
- `zenoh-features() -> string`

Rust: forward to upstream `zenoh::GIT_VERSION` + `zenoh::FEATURES`.

TS: `zenohGitVersion()` + `zenohFeatures()` async helpers; `AdminKe`
frozen const object with all admin-space keyexpr segment literals
(mirrors upstream `zenoh::api::admin::KE_*`).
