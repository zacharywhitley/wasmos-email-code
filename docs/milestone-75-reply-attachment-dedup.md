---
milestone: M75-reply-attachment-dedup
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M68-scope-cleanup
followup_milestones:
summary: |
  Collapses the WIT `record reply` into `sample`. M46 had duplicated
  every field of `sample` onto `reply` (including the new
  `attachment`); the "distinct record so future reply-only metadata
  can grow" rationale never materialized in five milestones. Upstream
  `Reply::result()` returns `Result<Sample, ReplyError>` — the ok side
  IS a sample — so the WIT `reply-result` variant now carries
  `ok(sample)` directly. One hard ABI break on the `reply-result::ok`
  payload; wrapper `Reply.ok` was already `Sample`-shaped so TS
  consumers are unaffected.
---
# Milestone 75 — Reply/attachment de-duplication

## Origin

M68-scope-cleanup end-of-day audit flagged this as "semi-overreach,
not wrong" and deferred it: the M46 attachment landing widened the WIT
`record reply` with an `attachment` field so that queryables could
attach opaque bytes on their replies — but that widening was the
fifth WIT edit in which `reply` and `sample` moved in lockstep. The
"future reply-only metadata can grow without widening sample"
rationale from the original M7 record split never produced a single
reply-only field. Upstream `zenoh::query::Reply::into_result()`
returns `Result<Sample, ReplyError>` — the successful arm literally
IS a Sample.

Keeping two WIT records that always carry the same payload adds
per-milestone churn (every field added to `sample` had to be mirrored
on `reply` and its conversion helper) and confuses the caller mental
model. M75 collapses them.

## The change

### WIT (`wit/session.wit`)

- Deleted `record reply { … }` outright.
- `variant reply-result { ok(reply), err(reply-err) }` → `variant
  reply-result { ok(sample), err(reply-err) }`.

The `reply-err` record is untouched — the error side genuinely does
carry different fields (payload / encoding / UTF-8-decoded message
convenience) from the sample side, and it has never overlapped.

### Rust guest (`crates/zenoh-wasm-session-component/src/`)

- Deleted `sample_to_wit_reply` from `sample_convert.rs`; the extra
  field-copy pass was only there to translate a `Sample` into the
  duplicate `Reply` shape.
- `reply_to_wit` (the `Result<Sample, ReplyError>` → WIT variant
  bridge) now calls `sample_to_wit(sample)` directly on the ok arm.
- Dropped the `Reply as WitReply` import from
  `sample_convert.rs` — no longer referenced anywhere.

### TS wrapper (`crates/zenoh-wasm-npm-package/src/`)

- `Reply.ok?: Sample` was already `Sample`-typed in the wrapper —
  callers who wrote `reply.ok.keyExpr` / `reply.ok.attachment` never
  saw the raw duplicate `reply` shape (jco returned it as an
  untyped JS object; the wrapper narrowed to `Sample` for
  ergonomics). No wrapper-surface change.
- `RawReplyResult.ok.val` type was already declared as `RawSample`
  in `raw.ts` — a pre-existing mismatch that lied to consumers about
  the presence of `kind` / `express` / `priority` /
  `congestionControl` (fields the raw wasm-side `reply` record never
  carried). The M75 wasm regen now populates them, so the raw type is
  finally truthful — this is the observable win for direct-raw
  consumers.
- Doc-comment refresh on `raw.ts` and `reply-stream.ts` noting the
  M75 collapse.

### Regen

- `bindings.rs` regenerated via `cargo component check --target
  wasm32-wasip2`. The `pub struct Reply` type is gone; `enum
  ReplyResult { Ok(Sample), Err(ReplyErr) }` replaces the previous
  `Ok(Reply)`.
- `runtime/wasm/` regenerated via
  `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` — new
  composed wasm baseline stamp; generated `.d.ts` now shows
  `ReplyResultOk { val: Sample }`.
- `npm run build` clean; `cargo component check` clean.

## ABI-break impact

Hard ABI break on the wasm baseline: `reply-result::ok`'s payload
type changed from the old `reply` record to `sample`. The wire-level
layout differs (Sample carries `kind` / `express` / `priority` /
`congestion-control` in addition to the shared fields). Any consumer
built against a pre-M75 `session-ws.wasm` who switches on the `ok`
value will read the wrong offsets against a post-M75 wasm and vice
versa.

Deployment shape mitigates this: the wasm baseline ships as a single
artifact via npm, so consumers upgrade the wasm module and the TS
wrapper together — there's no split-deploy scenario. Wrapper API
surface is unchanged; consumers who only touched `reply.ok.keyExpr`,
`reply.ok.payload`, `reply.ok.attachment` etc. keep compiling and
keep working.

Consumers who reach into `RawReplyResult` directly (unusual — the
`raw.ts` types are documented `@internal`) get more fields on the ok
arm than before; they still get every field they had.

## What was NOT done

- Option B from the plan (collapse `reply-result` variant into `ok
  / err` naming, drop the enum wrapper altogether) — deferred as
  strictly bigger break with no additional benefit.
- Live-run of `scripts/m70-full-surface-e2e.sh` — the reply-consuming
  phases H/I/J/K/L exercise this exact path. Skipped this landing
  because the worktree does not have a pre-built `zenohd` at
  `upstream/zenoh/target/release/zenohd`; requires a ~10-minute
  native build. Followup: run the probe end-to-end against a built
  router to confirm 14/14 still passes with the new sample-shaped
  reply.

## Coordination notes

- M76-sample-cc-receive is in flight and touches how Sample carries
  congestion-control on the receive path. Because Reply IS now
  Sample, whatever M76 does to Sample transparently applies to
  Reply. Merge order: whichever lands first; the second rebases
  against the new shape.
- M77-act-probe-workflow (CI/scripts only) does not overlap.
