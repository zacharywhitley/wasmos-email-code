---
milestone: M47-priority-reliability-encoding
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M46-attachment
followup_milestones:
summary: |
  Closes the M43 top-5 gaps #4 and #5 in one milestone: Priority
  enum, Reliability enum, express flag, and encoding-setter all
  land as new optional params on `session.put-with-options`.
  Publisher-scoped versions of these knobs are followup work
  (M48-publisher-builder).
---
# Milestone 47 — Priority + Reliability + Express + Encoding on putWithOptions

## Origin

M43-scope-audit top-5 gaps #4 (Priority + Reliability) and #5
(Encoding-setter). Combined into one milestone because they all extend
the same WIT method (`put-with-options`) via the same additive-params
pattern established in M46-attachment.

## Surface

### WIT

Two new enums:
```wit
enum priority {
    real-time, interactive-high, interactive-low,
    data-high, data, data-low, background,
}
enum reliability { best-effort, reliable }
```

`put-with-options` gains four new optional params:
```wit
priority: option<priority>,
reliability: option<reliability>,
express: option<bool>,
encoding: option<string>,
```

Note: `Priority` omits the upstream protocol-level `Control` class
(reserved for internal Zenoh signalling, not user-facing).

### Rust wrapper

- Two mapping helpers: `wit_priority_to_upstream`,
  `wit_reliability_to_upstream`
- `put_impl` widened with 4 new params; forwards to upstream
  builder's `.priority(_)`, `.reliability(_)`, `.express(_)`,
  `.encoding(_)`

### JS/TS wrapper

- `RawPriority` union type (7 values)
- `RawReliability = 'best-effort' | 'reliable'`
- `Session.putWithOptions(k, p, options)` widened with priority,
  reliability, express, encoding fields

### Wasm baseline

Regenerated.

## MVP scope excluded (M48 followups)

- Publisher-scoped defaults (`.priority()` etc on the Publisher
  builder). Currently publishers inherit upstream defaults; per-put
  overrides via `put-with-options` are the only way to change them.
- `Priority`/`Reliability`/`Encoding` on `session.get` / `Query.reply`
  (M49 followup; those methods take similar options).

## Verification

- `cargo component check` on session-component (wasm32-wasip2): clean
- npm build: clean
- `regen-runtime.sh`: clean

## Milestone tracker — M43 top-5 status

- #1 declare_publisher — M44 ✓
- #2 session.delete + sample.kind — M45 ✓
- #3 Attachment — M46 ✓
- #4 Priority + Reliability — M47 ✓
- #5 Encoding-setter — M47 ✓

**All five M43-top-5 gaps closed.** Second-tier from the audit
(Liveliness, session.info, declare_keyexpr, get timeout/target) is
the next batch.
