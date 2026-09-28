---
milestone: M61-config-read
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M60-querier
followup_milestones:
summary: |
  session.get-config for reading current session config as JSON.
  Complements the existing update-config write path.
---
# Milestone 61 — session.get-config

WIT: `session.get-config(key: string) -> result<string, session-error>`;
empty key returns whole config.

Rust: `SessionResource::get_config` — empty key uses upstream Display
impl (`.to_string()` → `.to_json()`); non-empty uses
`GenericConfig::get(key)` for dotted-path lookup.

TS: `Session.getConfig(key?): Promise<string>` with feature-detect.
