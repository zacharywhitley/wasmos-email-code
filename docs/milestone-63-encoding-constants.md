---
milestone: M63-encoding-constants
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M62-entity-getters
followup_milestones:
summary: |
  Well-known Encoding constants module. Mirrors upstream
  `zenoh::bytes::Encoding` const set (TEXT_PLAIN, APPLICATION_JSON,
  IMAGE_PNG, etc). Pure convenience — the WIT boundary uses strings.
---
# Milestone 63 — Encoding constants

TS only. New `Encoding` frozen const object + `EncodingName` type
union. Consumers should prefer these over magic strings for
typo-safety.

Usage:
```ts
import { Encoding } from '@tegmentum/zenoh-wasm';
await sess.putWithOptions('demo/x', bytes, { encoding: Encoding.APPLICATION_JSON });
```
