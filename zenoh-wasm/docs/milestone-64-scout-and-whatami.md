---
milestone: M64-scout-and-whatami
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M63-encoding-constants
followup_milestones:
summary: |
  scout() for peer discovery + WhatAmI enum + Hello record. Upstream
  gates zenoh::scouting on #[cfg(not(target_family = "wasm"))] — UDP
  multicast is unavailable in wasm hosts, so scout() returns a clear
  error explaining the limitation. WIT + wrapper kept for API
  completeness on future non-wasm compositions.
---
# Milestone 64 — scout + WhatAmI

WIT: `enum what-am-i { router, peer, client }`, `record hello`,
top-level `scout(what?, config?, timeout-ms) -> result<list<hello>>`.

Rust: `scout()` returns `SessionError::Other("scouting unavailable
in wasm target — upstream zenoh::scouting is gated...")`. Not a
technical shortcoming — a fundamental wasm-platform limitation.

TS: `scout()` async function + `Hello` / `WhatAmI` types exported
from `index.ts`. Consumers who need discovery should use explicit
`connect.endpoints` in session config.
