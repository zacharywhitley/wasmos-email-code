# Milestone 35 — DropNotice capability + config

Status: **shipped** (config-field-only surface; InitSyn capability
bit deferred to M36 per scope-discipline authorization). Extends
M34-dropnotice-wire (patch 0051) with an operator-visible knob for
the router's per-face `OAM(OAM_DROP_NOTICE)` flush cadence: a new
`zenoh::Config::observability::drop_notice_cadence_ms` field wired
through `TablesData` → `Gateway::new_transport_unicast`, gated by
`resolve_drop_notice_cadence` for the disable path.

## Scope discipline: InitSyn bit → M36

The M34 followup brief scoped M35 as **capability bit + config
field**. The InitSyn `SupportsDropNotice` extension-bit path was
enumerated (see § "Files touched by a full capability bit"
inventory below), found to hit ≥ 13 files across
`commons/zenoh-protocol`, `commons/zenoh-codec`, and the
`io/zenoh-transport/src/unicast/establishment/*` FSMs, and
therefore scoped down per the milestone's own escape hatch:

> If InitSyn extension list requires touching protocol-version
> negotiation code deeply (>10 files), scope down to just the
> config field + always-on emit (M34's current default) —
> capability negotiation would then be M36.

The config field alone captures the operator-control story M34's
retro flagged: an operator who wants to disable the ~60-byte/250 ms
wire cost can now do so with an explicit
`observability.drop_notice_cadence_ms = 0` config value, without
touching the InitSyn codec matrix. Capability negotiation for the
_receive_ side (a router auto-detecting that a peer speaks M34+
before spawning a flush task at all) remains valuable but is now
independently sequenceable behind the M35 field.

### Files touched by a full capability bit (M36 inventory)

Enumerated but not touched by this milestone. Recording the count
so M36 can re-audit if the codec surface has changed:

1. `commons/zenoh-protocol/src/transport/init.rs` — add `ext_drop_notice: Option<ext::DropNotice>` to `InitSyn` + `InitAck` structs + `rand()` helpers.
2. `commons/zenoh-codec/src/transport/init.rs` — 4 codec sites (InitSyn read + write, InitAck read + write).
3. `io/zenoh-transport/src/unicast/establishment/ext/drop_notice.rs` — new file (~200 LOC, mirroring `ext/lowlatency.rs`).
4. `io/zenoh-transport/src/unicast/establishment/ext/mod.rs` — add `pub(crate) mod drop_notice`.
5. `io/zenoh-transport/src/unicast/establishment/open.rs` — plumb send-init-syn / recv-init-ack.
6. `io/zenoh-transport/src/unicast/establishment/accept.rs` — plumb recv-init-syn / send-init-ack.
7. `io/zenoh-transport/src/unicast/establishment/cookie.rs` — persist `is_drop_notice_supported` across the InitAck cookie boundary.
8. `io/zenoh-transport/src/unicast/mod.rs` — extend `TransportConfigUnicast` with the flag.
9. `io/zenoh-transport/src/unicast/manager.rs` — set the flag from `TransportManagerConfig`.
10. `io/zenoh-transport/src/unicast/transport_unicast_inner.rs` — accessor trait.
11. `io/zenoh-transport/src/unicast/universal/transport.rs` — impl accessor.
12. `io/zenoh-transport/src/unicast/lowlatency/transport.rs` — impl accessor.
13. `io/zenoh-transport/src/unicast/test_helpers.rs` — mock impl.

Plus test surface in `commons/zenoh-codec/tests/` for round-trip
codec coverage — likely +2 files. **Total: ~15 files touched, ~400+
LOC.** That is out of proportion to a single boolean the operator
can already control via the M35 config field.

## Design

### Config field — `observability.drop_notice_cadence_ms: Option<u64>`

Added to `zenoh_config::ObservabilityConf`, adjacent to the M25
`drops_by_subscriber_cap` field. Shape and lifecycle mirror
`drops_by_subscriber_cap` deliberately — same allow-list
(`observability/*` per patch 0043), same live-update path
(M28-live-config-hook subscriber → `TablesLock::update_config`),
same "field-absent means M34 default" semantic.

Resolution table:

| Config value | Runtime `Option<Duration>` | Behaviour |
| ---: | :--- | :--- |
| absent / `None` | `Some(250ms)` | M34 default — always-on emit. |
| `Some(n>0)` | `Some(n ms)` | Operator-tuned cadence. |
| `Some(0)` | `None` | Operator-disabled emit. |

The `Some(0)` sentinel avoids adding a new enum type (either
`ObservabilityEmitMode::{Default, Custom(u64), Disabled}` or a
separate boolean field). Rationale: `Some(0)` is unambiguous
because a 0 ms cadence would be a busy-spin — no operator would
ever want it as a real cadence. Sentinel documented on the field
comment; a helper `resolve_drop_notice_cadence(Option<u64>) →
Option<Duration>` implements the mapping so `TablesData::new` and
`TablesLock::update_config` share a single implementation.

### `TablesData::drop_notice_wire_flush_cadence: Option<Duration>`

Widened from M34's bare `Duration` to `Option<Duration>`. `None`
means "do not spawn the wire-flush task on new faces". Populated
by `TablesData::new` from
`resolve_drop_notice_cadence(config.observability().drop_notice_cadence_ms())`;
retuned by `TablesLock::update_config` on a live observability
change.

### `Gateway::new_transport_unicast` — gate the spawn

The M34 code always called
`face.spawn_drop_notice_wire_flush(flush_cadence)` after face
construction. The M35 shape wraps this in `if let Some(cadence) =
flush_cadence`, matching the resolver's disable path.

The receive-side hook installation (`install_drop_notice_delivery`)
is **not** gated on the cadence field — receiving is cheap (no
wire cost; it just decodes frames the router-side already sent).
The cadence config only gates the _send_ side. This is symmetric
with M34's "unrecognised OAM ids are silently dropped by every
HAT" observation: the cost of receiving one more frame per face
per 250 ms is negligible.

### Backward compatibility

M34's shape is preserved bit-for-bit for operators who do not opt
in to the M35 config field. All 9 M34 dropnotice tests pass
unchanged: the resolver's `None → Some(250ms)` arm delivers the
M34 default, and the M34 `spawn_wire_flush_task_ticks_and_emits_oam`
test's 2 ms cadence still flows through unchanged (
`Face::spawn_drop_notice_wire_flush` is a direct call in that
test, bypassing the config-driven gate).

Wire-protocol backward compatibility: unchanged from M34 (no new
InitSyn extension bit — deferred to M36). The `OAM_DROP_NOTICE`
frame reserved in `commons/zenoh-protocol/src/network/oam.rs` and
the demux intercept path in `demux.rs` are the M34 surface; M35
adds no new on-wire bytes.

### Wrapper surface

TS-side surface extended to match:

* `ObservabilityConfig.dropNoticeCadenceMs?: number` — added to
  the wrapper's typed config shape. Serialized as
  `observability: { drop_notice_cadence_ms: N }` (upstream
  snake_case). `0` is a legal value and must not be filtered by
  the `typeof … === 'number'` guard — verified by the wrapper's
  serializer test discipline.
* `SessionConfigUpdate.observability.dropNoticeCadenceMs?: number`
  — same field on the live-update surface. Live retune lands via
  the M28-live-config-hook subscriber that already fires on any
  `observability/*` notification (no allow-list widening needed).

The wrapper does not add a raw-runtime WIT surface for the cadence
value — `Session.updateConfig` takes an arbitrary JSON5 payload
that the guest walks and feeds to
`Notifier::insert_json5`; the new key is transparent to the WIT
boundary. Skipping WIT changes also skips the M25-regen-canary
trigger — the transpiled runtime does not need a rebuild.

## Verification

### Rust integration tests

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib --features "test unstable" \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **14 passed** (5 M33 + 4 M34 + 5 M35 new).

M35 new:

* `resolve_drop_notice_cadence_table` — resolver mapping unit
  test. Locks in the three-arm table (unset / `Some(0)` /
  `Some(n>0)`) plus the `DROP_NOTICE_DEFAULT_CADENCE_MS = 250`
  invariant that preserves M34's cadence.
* `harness_default_cadence_matches_m34_baseline` —
  `HarnessBuilder::new()` (no cadence override) produces a
  `TablesData` with `Some(250ms)`. Pins the "pre-M35 operator
  sees M34 behaviour" invariant.
* `config_custom_cadence_flows_to_tables_data` — with
  `HarnessBuilder::drop_notice_cadence_ms(Some(500))` the
  `TablesData` slot reads `Some(500ms)`. Pins the operator-tuning
  path.
* `config_zero_cadence_disables_automatic_wire_flush` — with
  `drop_notice_cadence_ms=0` the `TablesData` slot reads `None`,
  `Gateway::new_transport_unicast` does not spawn the flush task,
  and driving 8 drops through a Broken-mock face produces zero
  `OAM_DROP_NOTICE` frames on the recorder over a 600 ms window
  (well past M34's default 250 ms cadence). Bumps the M18 counter
  as sanity ("disable silences the wire flush, not the M18
  accounting").
* `tables_lock_update_config_retunes_drop_notice_cadence` —
  live-update path. Baseline default → `update_config(500)` →
  `TablesData` shows `Some(500ms)` → `update_config(0)` →
  `TablesData` shows `None`.

### Full `cargo test -p zenoh --features test unstable --lib`

**123 passed; 0 failed; 0 ignored** — M34 baseline was 118; the
5 new M35 tests are the entire delta.

Additionally, `cargo test -p zenoh --features "internal,unstable"
--lib tests::live_config` — the M28 live-config-hook integration
test that exercises the same `TablesLock::update_config` code
path M35 extended — still passes 1/1.

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean, no new warnings.
* `wasm32-wasip2` (`--no-default-features --features
  link-memory`) — clean; the config field flows through the same
  code paths and is a plain `Option<u64>`.

### Wasm regen

`bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`
regenerated as follows:

* `session.core3.wasm`: 2 096 232 → 2 103 931 bytes (+7 699 bytes)
  — the config field is behind the JSON5 boundary but the
  monomorphized `Config` struct grew by one `Option<u64>`, plus
  the resolver helper and the `Option<Duration>` widening of
  `TablesData::drop_notice_wire_flush_cadence` add code paths
  that survive wasm-opt.
* `.baseline-hash` refreshed
  (`df7ec9740d84f1d45b208c5117dd3974ff23b76a4eaa1c63573160564a412cee`).
* Other core wasm modules (`.core.wasm`, `.core2.wasm`,
  `.core4.wasm`) unchanged.

WIT unchanged — `session.wit`'s `update-config` already accepts
an arbitrary JSON5 string, so the new observability field crosses
the component boundary as a JSON5 key with no WIT surface
extension.

### Baseline preservation

All baselines pass unchanged:

* `scripts/m11-cross-session-e2e.sh` — 20/25 samples received.
* `scripts/m21-wrapper-polish-e2e.sh` — m21-a + m21-b PASS.
* `scripts/m22-observability-e2e.sh` — no drops in steady state.
* `scripts/m23-lru-e2e.sh` — dropped/cap accounting unchanged.
* `scripts/m25-shard-cap-config-e2e.sh` — cap=512 probe.
* `scripts/m27-router-e2e.sh` — router-side pubsub.
* `scripts/m29-update-config-e2e.sh` — update-config live-mutate.
* `scripts/m30-wit-observability-e2e.sh` — cap flip observability.
* `scripts/m33-dropnotice-e2e.sh` — 9 M33+M34 tests unchanged
  (the M35 additions are a superset; the M33 script's
  test-count assertion asserts on M33+M34 by name so the
  additions do not perturb it).

## M36-followup

Two loose ends surface as M36-scope work:

1. **InitSyn `SupportsDropNotice` extension bit.** Actually wire
   the capability negotiation the M34 retro identified. The
   file-count audit above suggests the FSM plumbing is the bulk
   of the work; the state-carrier and codec pieces are relatively
   mechanical. With the M35 config field already shipped, the
   InitSyn bit becomes a router-side auto-gate: when a peer
   advertises `SupportsDropNotice`, spawn the flush task at the
   configured cadence; when it does not (pre-M34 peer), don't
   spawn even if the operator's cadence is set — the wire cost
   is 100% wasted.

2. **Live retune of already-spawned per-face tasks.** The M35
   `TablesLock::update_config` change flips
   `TablesData::drop_notice_wire_flush_cadence` for
   `new_transport_unicast` calls that follow the update, but
   already-spawned flush tasks continue ticking at their
   spawn-time cadence. Retuning them would require:
   * a per-task control channel (`mpsc<Duration>`) on
     `FaceState`, or
   * a shared `Arc<AtomicU64>` cadence slot the task's sleep
     loop reads each tick.

   The `Arc<AtomicU64>` approach is simpler and matches the M27
   "resize in place on live faces" discipline. Scope for M36
   alongside the InitSyn bit — both share the same peer/face
   walk logic.
