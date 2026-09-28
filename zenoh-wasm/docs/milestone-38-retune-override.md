---
milestone: M38-retune-override
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0057-dropnotice-per-face-cadence-override.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-retune-face
  - M38-combined-stack-verify
followup_milestones:
summary: |
  Per-face DropNotice wire-flush cadence override map. A new
  `observability.drop_notice_face_cadence_overrides:
  HashMap<ZenohId, u64>` config key composes on top of the runtime
  default `drop_notice_cadence_ms`, letting operators tune specific
  high-fanout faces independently. Live-mutable via the M28
  `observability/*` allow-list; the M37 per-face walk consults the
  override map per face and retunes existing tasks in place. M36
  peer-capability gate always wins over an override (safety guarantee).
---
# Milestone 38 — Per-face DropNotice cadence override map

Status: **shipped** (patch 0057). Closes the M37-retune-face
landing doc §M38-followup:

> Per-face cadence override map for high-fanout tuning would need
> a `HashMap<ZenohIdProto, u64>` on TablesData + a new observability
> config key + walk consultation.

The M37 walk (patch 0055) applied the runtime-scoped cadence
uniformly to every face; a large deployment may want to tune
specific high-fanout faces (which contribute more drops) to a
smaller cadence than default low-traffic faces. This milestone
adds a per-face override table that composes cleanly with every
existing DropNotice gate (M35 cadence config, M36 peer-capability
bit, M37 per-face walk).

## Design

### Config field — `HashMap<ZenohId, u64>`

Added to `zenoh_config::ObservabilityConf`, adjacent to the M35
`drop_notice_cadence_ms` field:

```rust
drop_notice_face_cadence_overrides: HashMap<ZenohId, u64>,
```

`ZenohId` (the wrapper) chosen at the config layer to match the
existing `id: Option<ZenohId>` field convention. Runtime-side
storage is the raw `HashMap<ZenohIdProto, u64>` (cheap `From<ZenohId>`
key-only remap at `TablesData::new` time, and again in
`TablesLock::update_config` on live retunes).

Value semantics mirror `drop_notice_cadence_ms`:

| Override value | Behaviour on the keyed face |
| ---: | :--- |
| `n > 0` | cadence in ms — wins over the runtime default. |
| `0`     | disable emit for this face only — the runtime default stays in effect for every other face. |
| (key absent) | runtime default passes through unchanged (pre-M38 shape). |

Default is an empty map, so pre-M38 operators see zero behavioural
change. Serialized as a JSON object with hex-string zid keys (via
`ZenohIdProto`'s existing `visit_str` serde deserializer):

```json5
observability: {
  drop_notice_cadence_ms: 250,
  drop_notice_face_cadence_overrides: {
    "d2f81e9a01b8d1c1a7e75c8f2b32d0e4": 100,
    "0011223344556677": 0,
  },
}
```

Live-mutable via the same `observability/*` allow-list (patch 0043,
M28-live-config-hook) as `drop_notice_cadence_ms`. Mid-flight
override changes propagate to existing faces through the same M37
per-face walk in `TablesLock::update_config`.

### Composition helper — `resolve_face_drop_notice_cadence`

Single source of truth for "how does an override combine with the
runtime default?":

```rust
pub(crate) fn resolve_face_drop_notice_cadence(
    default_cadence: Option<Duration>,
    override_ms: Option<u64>,
) -> Option<Duration> {
    match override_ms {
        Some(0) => None,
        Some(n) => Some(Duration::from_millis(n)),
        None => default_cadence,
    }
}
```

Two call sites use it:

1. **`Gateway::new_transport_unicast`** (face-creation) — resolves
   the effective cadence for a new face, feeding it to the M35/M36
   gate check that decides whether to spawn.
2. **`TablesLock::update_config`** (live retune) — the M37 walk
   feeds each face's zid override into this helper to compute the
   walk's per-face target atomic value.

Shape mirrors the M35 `resolve_drop_notice_cadence` (`Some(0) →
None` sentinel for the "disable" branch). Extracting to a
single free function guarantees the two call sites agree
byte-for-byte on the composition table.

### Composition ordering — M36 gate wins over override

The gate composition rule is unchanged from M36/M37; the M38 layer
just replaces "runtime default" with "resolved override or default"
on the cadence half:

```
spawn ⇔ peer_supports_drop_notice ∧ effective_cadence.is_some()
```

Where `effective_cadence = resolve_face_drop_notice_cadence(default, override)`.

Concretely: a face whose peer never advertised `SupportsDropNotice`
stays clamped to 0 regardless of override — the operator's override
does NOT bypass the M36 safety gate. This prevents an override
from silently unmasking wasted OAM traffic to pre-M34 peers who
would silently discard the OAM id (100% wire waste).

The `m38_override_respects_m36_peer_gate` test locks this in.

### `TablesData` field

Added alongside `drop_notice_wire_flush_cadence`:

```rust
pub(crate) drop_notice_face_cadence_overrides:
    HashMap<ZenohIdProto, u64>,
```

Populated at `TablesData::new` from the config (`ZenohId →
ZenohIdProto` key remap). Live-updated by
`TablesLock::update_config` on every observability config delta —
the walk snapshots the new map into this slot, then re-uses it
during the per-face retune walk. Empty map is the default
(pre-M38 baseline).

### `TablesLock::update_config` walk extension

Same M37 walk shape, with two additions:

1. **Snapshot the new override map** into `TablesData` before the
   walk starts (mirroring the M35 cadence snapshot on the same
   line).
2. **Consult the map per face**: for each face_state in the walk,
   look up `overrides_ref.get(&face_state.zid).copied()`, feed
   `(new_cadence, override)` into `resolve_face_drop_notice_cadence`,
   compose with the M36 peer-capability gate as before.

The walk still runs unconditionally (per the M37 rationale —
faces built between two update_configs need to sync). Tracing tag
switched from `M37-retune-face` to `M38-retune-override` and now
includes `override_hit_count` + `override_map_size` counters
alongside the M37 counters.

### `HarnessBuilder` extension

New setter:

```rust
pub(crate) fn drop_notice_face_cadence_overrides(
    mut self,
    overrides: HashMap<ZenohId, u64>,
) -> Self { ... }
```

Seeds the config at gateway build time so tests can assert on
face-creation-time override behaviour. `None` (the default) keeps
the map empty — every existing M33/M34/M35/M36/M37 test's
gateway construction preserves pre-M38 semantics.

## Verification

### Rust integration tests

```
cargo test -p zenoh --features "test unstable" --lib \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **28 passed** (5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37 +
**4 M38 new**).

M38 new tests:

* `m38_override_applied_at_face_creation` — harness cfg with
  override `{ pub_zid: 700 }` + default cadence 250ms. Creates a
  face with matching zid + capable peer. Asserts the atomic reads
  700 (not 250) AND that the flush task is actually emitting at
  the 700ms cadence.
* `m38_live_override_retunes_existing_task` — harness with no
  override + face at atomic=250. `update_config` adds override
  `{ zid: 700 }`. Asserts the atomic transitions 250 → 700 via
  the M37 walk's in-place retune (task NOT respawned).
* `m38_live_override_removed_falls_back_to_default` — reverse
  transition. Harness cfg with override + face at atomic=700.
  `update_config` with empty override map. Asserts atomic
  transitions 700 → 250 (walk resolves `override=None → default`
  fallback).
* `m38_override_respects_m36_peer_gate` — safety guarantee.
  Harness cfg with override `{ zid: 700 }` + face with
  `drop_notice_supported=false`. Asserts atomic stays at 0 (M36
  gate clamps regardless of override) AND that no OAMs appear.

### Full `cargo test -p zenoh --features "test unstable" --lib`

**137 passed; 0 failed; 0 ignored** — pre-M38 baseline was 133;
the 4 new M38 tests are the entire delta.

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean, no new warnings.
* `wasm32-wasip2` (`--no-default-features --features link-memory`)
  — clean. The new `HashMap` field is a plain data structure with
  no thread/OS APIs; compiles unchanged on wasip2.

### e2e script

`scripts/m33-dropnotice-e2e.sh` phase A updated:

* New patch canary for 0057 (grep for
  `drop_notice_face_cadence_overrides` in the config crate).
* Test-count assertion bumped 24 → 28.

## Backward compatibility

* Wire protocol unchanged. Zero on-wire delta.
* Empty override map is the default, so pre-M38 operators observe
  zero behavioural change — every face still resolves to the
  runtime default via the `None → default_cadence` branch of
  `resolve_face_drop_notice_cadence`.
* M35 `TablesData::drop_notice_wire_flush_cadence` behaviour is a
  strict superset — the field is still populated + consulted
  exactly as it was pre-M38, just now optionally overridden per
  face.
* M36 peer-capability gate preserved — an override on a face
  whose peer doesn't advertise `SupportsDropNotice` still stays
  silent (safety-critical: prevents wire waste to pre-M34 peers).
* M37 walk semantics preserved — same four transitions (spawn,
  retune, disable, no-op) drive the same atomic-swap logic, just
  now with an extra override-map consultation to compute the
  target.
* All 133 pre-M38 lib tests pass unchanged.
* No wrapper WIT surface change — the config field is transparent
  to `Session::updateConfig` (the wrapper feeds arbitrary JSON5
  to `Notifier::insert_json5`; empty override map is the default
  behaviour for pre-M38 clients).

## M39-followup

Two loose ends surface as M39-scope work:

1. **Gate-outcome counter arms for override-driven transitions.**
   The M37-gate-audit `FaceState::drop_notice_gate_outcome`
   tri-state counter (`ON_CAPABLE`, `OFF_NON_CAPABLE`,
   `OFF_CADENCE_ZERO`) does not currently distinguish
   override-driven spawn/disable transitions from the M35/M36
   causes. Extending the encoding to a 4th arm (e.g.,
   `OFF_FACE_OVERRIDE_ZERO`) plus a 5th (`ON_FACE_OVERRIDE`)
   would let operators tell "spawned because of override" from
   "spawned because of default" in Prometheus dashboards. Deferred
   because the counter contract is a WIT-visible surface (M38-gate-audit-wit
   landed patch 0056) — extending it needs a WIT enum widening +
   session.core3.wasm regen.

2. **Admin-space read-only accessor.** An operator inspecting
   `admin/@/local/router/*` may want to see the effective per-face
   cadence AND the override map contents. The M37-retune-face
   doc's §M38-followup(2) also flagged this; still an M39
   candidate — nice-to-have, not blocking any known caller.
