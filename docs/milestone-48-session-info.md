---
milestone: M48-session-info
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M47-priority-reliability-encoding
followup_milestones:
summary: |
  `Session.info()` returning zid + connected routers + connected peers.
  First second-tier item from the M43 audit. Flattens upstream's
  three separate awaits (info.zid, .routers_zid, .peers_zid) into
  one WIT record for single-call access.
---
# Milestone 48 — Session.info()

## Surface

WIT:
```wit
record session-info {
    zid: string,
    routers: list<string>,
    peers: list<string>,
}
```
`session.info: func() -> result<session-info, session-error>`

Rust: `SessionResource::info` awaits upstream `info.zid()`,
`.routers_zid()`, `.peers_zid()` and flattens to the record.
routers_zid/peers_zid return `Box<dyn Iterator<Item=ZenohId>>` (sync
iterator after the outer await, not an async stream), so `.collect()`
is direct.

TS: `Session.info(): Promise<SessionInfo>` with feature-detect.
`SessionInfo` type exported from index.ts.
