---
milestone: M45-session-delete
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M44-declare-publisher
followup_milestones:
summary: |
  Ships `Session.delete(keyExpr)` and the `SampleKind` (put/delete)
  distinction on the WIT `sample` record. Second core-Zenoh-capability
  delivery from the M43-scope-audit top-5 gap list. Wraps upstream
  `Session::delete(key_expr).await`. Sample record gains a `kind`
  field (ABI break on the record shape). Wrapper Sample interface
  gains matching `kind: 'put' | 'delete'`. Replay storage adapters
  default restored samples to `kind: 'put'`.
---
# Milestone 45 — session.delete + sample kind

## Origin

M43-scope-audit top-5 gap #2. Complements M44-declare-publisher (which
already gave publishers a `.delete()` method); this milestone adds the
session-level `delete(keyExpr)` and — critically — the SampleKind
distinction so subscribers can tell put from delete on inbound
samples.

## Surface

### WIT (`wit/session.wit`)

New enum:
```wit
enum sample-kind {
    put,
    delete,
}
```

Sample record gains a required `kind` field. Session resource gains:
```wit
delete: func(key-expr: string) -> result<_, session-error>;
```

### Rust wrapper

- `sample_convert::sample_to_wit` maps upstream `SampleKind::{Put, Delete}`
- `SessionResource::delete` forwards to `session.delete(key_expr).await`

### JS/TS wrapper

- `RawSampleKind = 'put' | 'delete'` + `kind` field on `RawSample`
- `SampleKind` type exported from `sample.ts` + `kind` field on `Sample`
- `Session.delete(keyExpr)` with feature-detect
- Replay storage adapters (sqlite, indexeddb) hardcoded to `kind: 'put'`
  since delete samples are not persisted for replay

### Wasm baseline

Regenerated. Sample record gained one field, session resource gained
one method; baseline size delta minimal.

## ABI break note

The `sample` record widened from 5 fields to 6 (added `kind`). This
is a hard ABI break: pre-M45 consumers reading a wasm baseline built
against pre-M45 WIT would miss the kind field. Since the wasm baseline
ships as a single npm artifact, there's no split-deploy scenario —
consumers upgrade wasm + wrapper together.

## Verification

- `cargo component check` on session-component (wasm32-wasip2): clean
- npm build (`tsc -p tsconfig.json`): clean after replay-storage
  adapter updates
- `regen-runtime.sh`: clean, new baseline stamped

## Followup

Next per M43 top-5: `M46-attachment` (Attachment on put/get/reply/sample).
