---
milestone: M68-scope-cleanup
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M67-matching-listener-stream
followup_milestones:
summary: |
  Retrospective cleanup of three overreach cases surfaced during
  end-of-day audit. Drops the M64 scout WIT+Rust+TS surface entirely
  (was always-erroring stub, upstream wasm-gated). Wires the M52
  reply timestamp param (was silently dropped). Drops deprecated
  M52 reply priority + congestion-control params (upstream also
  drops them since replies inherit query values). Marks the M65
  AdminKe constants as upstream-unstable in their doc strings.
---
# Milestone 68 — Scope cleanup

Retrospective honesty pass. Three cases of overreach identified and
addressed.

## 1. Scout — deleted entirely

**Was**: M64 shipped WIT `scout` func + `what-am-i` enum + `hello`
record + Rust stub returning `SessionError::Other("scouting
unavailable")` + TS `scout.ts` wrapper.

**Now**: All four surfaces deleted. Upstream `zenoh::scouting` is
`#[cfg(not(target_family = "wasm"))]` — physically unavailable on
wasm. Shipping a WIT surface that always errored was a false
promise. Consumers needing discovery use explicit
`connect.endpoints` in session config.

## 2. Reply timestamp — wired

**Was**: `query.reply-with-options` accepted `timestamp-ns: option<u64>`
but Rust discarded it (`// skipping the wire hookup here`).

**Now**: WIT signature changed to `timestamp: option<timestamp>` (the
M53 record). Rust reconstructs `uhlc::Timestamp` from `(ntp64, zid)`
via `TimestampId::from_str` + `Timestamp::new(NTP64(t.ntp64), id)`,
then calls `builder.timestamp(Some(ts))`. Round-trip works:
`sess.newTimestamp() -> Timestamp -> query.reply(payload, encoding,
{ timestamp })`.

## 3. Reply priority + congestion-control — dropped

**Was**: `query.reply-with-options` accepted both, Rust discarded them
via `let _ = priority; let _ = cc;`.

**Now**: Both dropped from the WIT signature. Upstream deprecated
`ReplyBuilder::priority` and `ReplyBuilder::congestion_control`
because replies always inherit the originating query's values;
keeping them at the WIT boundary while ignoring them was
misleading.

## 4. AdminKe constants — marked unstable

**Was**: `AdminKe.AT`, `AdminKe.ADV_PREFIX`, `AdminKe.PUB`, `AdminKe.SUB`,
`AdminKe.EMPTY` exported as if they were stable public API.

**Now**: JSDoc on each variant carries `⚠️ upstream internal — may
break in Zenoh minor releases`. Also called out at the module
level: upstream gates them behind `#[cfg(feature = "internal")]`.
`STAR` / `STARSTAR` remain unqualified (they're standard KE
wildcards, stable).

## ABI break note

The `query.reply-with-options` WIT signature changed shape:
- Old: `(key, payload, encoding, attachment, priority, cc, express, timestamp-ns)`
- New: `(key, payload, encoding, attachment, express, timestamp)`

Callers that opted into the with-options variant need to update.
Plain `reply(payload, encoding)` unaffected.

## Verification

- `cargo component check` on session-component (wasm32-wasip2): clean
- npm build (`tsc -p tsconfig.json`): clean
- `regen-runtime.sh`: clean
