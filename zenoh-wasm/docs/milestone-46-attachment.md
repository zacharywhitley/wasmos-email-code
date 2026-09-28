---
milestone: M46-attachment
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M45-session-delete
followup_milestones:
summary: |
  Adds Attachment (arbitrary opaque bytes) on the read path (Sample,
  Reply records) and on the write path (session.putWithOptions).
  Third core-Zenoh-capability delivery from the M43-scope-audit
  top-5. Widens `put-with-options` WIT signature with a new optional
  `attachment` parameter.
---
# Milestone 46 — Attachment on Sample/Reply + putWithOptions

## Origin

M43-scope-audit top-5 gap #3. Attachment is a first-class Zenoh
feature — arbitrary opaque bytes carried alongside the primary payload
for application-defined metadata (e.g. tracing IDs, session tokens,
schema versions).

## Surface

### WIT (`wit/session.wit`)

- `record sample.attachment: option<list<u8>>`
- `record reply.attachment: option<list<u8>>`
- `session.put-with-options` widened with `attachment: option<list<u8>>`
  parameter (ABI break on the existing signature)

### Rust wrapper

- `sample_convert::sample_to_wit` reads `sample.attachment()` upstream
- `sample_convert::sample_to_wit_reply` mirrors onto reply
- `SessionResource::put_impl` widened with `attachment` param;
  forwards to upstream builder's `.attachment(bytes)` when Some

### JS/TS wrapper

- `RawSample.attachment?: Uint8Array` + `Sample.attachment?: Uint8Array`
- `Session.putWithOptions(keyExpr, payload, { attachment })` accepts
  attachment in the options bag

### Wasm baseline

Regenerated.

## MVP scope excluded (followups)

- Attachment on `Publisher.put` / `Publisher.delete` (publisher-builder
  M45 followup — publisher-scoped defaults)
- Attachment on `session.get` (M47 followup — get takes options too)
- Attachment on `Query.reply` (M47 followup)

These follow the same pattern; deferring to keep this milestone
focused on the read side + the primary write path.

## Verification

- `cargo component check` on session-component (wasm32-wasip2): clean
- npm build: clean
- `regen-runtime.sh`: clean
