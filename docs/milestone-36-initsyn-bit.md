---
milestone: 36
name: initsyn-bit
status: shipped
depends_on: [33, 34, 35]
patches: [0053]
---

# Milestone 36 — InitSyn `SupportsDropNotice` capability bit

Status: **shipped**. Completes the M33 → M34 → M35 chain by
adding the third half of the router-side wire-flush gate: peer
capability negotiation via a fresh InitSyn/InitAck extension bit
(ext id 0x9). `Gateway::new_transport_unicast` now composes the
M36 bit with the M35 `observability.drop_notice_cadence_ms`
config field:

```text
spawn ⇔ flush_cadence.is_some() && peer_supports_drop_notice
```

Either half being off suppresses the per-face wire-flush task.
Pre-M34 peers (which do not advertise the M36 bit) therefore see
zero wasted `OAM(OAM_DROP_NOTICE)` bytes on the wire even when
the operator has set a cadence — a pre-M34 receiver would
silently discard the unknown OAM id per upstream's ext-skip
policy, so emitting is 100% wasted.

## Scope revisited

The M35 landing doc §"Files touched by a full capability bit"
enumerated ~13 files across `commons/zenoh-protocol`,
`commons/zenoh-codec`, and
`io/zenoh-transport/src/unicast/establishment/*`, and scoped the
InitSyn bit out to M36. The M36 patch confirms that count:

| Layer | Files | LOC (added) |
| :--- | ---: | ---: |
| Protocol type + rand() | 1 | ~35 |
| Codec (4 sites) | 1 | ~40 |
| Handshake ext (new file) | 1 | ~230 |
| ext/mod.rs registration | 1 | 5 |
| open.rs + accept.rs + cookie.rs FSM plumbing | 3 | ~80 |
| State carrier (mod.rs + trait + mock) | 3 | ~55 |
| Router-side gate (gateway.rs) | 1 | ~35 |
| Test harness (regions/mod.rs + FaceDef) | 1 | ~45 |
| Test cases (regions/dropnotice.rs, 3 new) | 1 | ~230 |
| e2e script bump + canary | 1 | ~10 |
| **Total** | **12** | **~765** |

The prediction was ~15 files / ~400 LOC. Files came in slightly
under (12), test surface came in over (three new integration
tests plus the harness `FaceDef` extension), and the handshake
ext ended up at ~230 LOC — bigger than the ~200 estimate because
the module has to explicitly wire OpenFsm's `send/recv_open_syn`
+ `send/recv_open_ack` slots even though they are no-ops (the
`OpenFsm` trait mandates them).

## Design

### Extension type — `SupportsDropNotice`

Modelled bit-for-bit on `LowLatency` (ext id 0x5):

```rust
pub type SupportsDropNotice = zextunit!(0x9, false);
```

`zextunit!` is a boolean-shaped extension — presence in the
extension list is the signal; there's no payload. Ext id 0x9 is
fresh (RegionName at 0x8 is the current tail); no id collision.

Both `InitSyn` and `InitAck` gain an `ext_supports_drop_notice:
Option<ext::SupportsDropNotice>` field; `rand()` picks Some/None
with 50/50 probability so the `zenoh-codec` round-trip test
exercises both branches on every seed.

### Handshake ext — `ext::drop_notice`

New file `io/zenoh-transport/src/unicast/establishment/ext/
drop_notice.rs`, ~230 LOC modelled bit-for-bit on
`ext::lowlatency`:

* `DropNoticeFsm<'a>` — zero-sized FSM handle, `new()`
  constructor.
* `StateOpen { is_drop_notice_supported: bool }` — open-side
  carrier with an `is_drop_notice_supported()` accessor.
* `StateAccept` — same shape, plus a `#[cfg(test)] rand()` for
  the cookie codec round-trip test.
* `OpenFsm` impl:
  * `send_init_syn` — emit ext iff local state is `true`
    (returns `Some(SupportsDropNotice::new())`).
  * `recv_init_ack` — narrow local state via
    `state.is_drop_notice_supported &= other_ext.is_some()`.
    Symmetric with lowlatency's peer-AND semantic.
  * `send/recv_open_syn` and `send/recv_open_ack` — no-ops.
    The capability is fully settled by the InitSyn/InitAck
    exchange (same pattern as lowlatency).
* `AcceptFsm` impl — symmetric on the accept side.
* `WCodec<&StateAccept>` + `RCodec<StateAccept>` — persist
  the negotiated bit as a single byte through the encrypted
  InitAck cookie boundary.

### FSM plumbing

* `open.rs` — `StateTransport::ext_drop_notice`,
  `OpenLink::ext_drop_notice`, initialiser at
  `StateOpen::new(true)` (every M34+ peer speaks the
  OAM_DROP_NOTICE decode path so the local side always starts
  by advertising), `send_init_syn` + `recv_init_ack` calls, the
  InitSyn struct literal field, and the final
  `TransportConfigUnicast::is_drop_notice_supported` population
  from `state.transport.ext_drop_notice.is_drop_notice_supported()`.

* `accept.rs` — symmetric: `recv_init_syn`, `send_init_ack`,
  cookie persistence at `send_init_ack` time (`state.transport.
  ext_drop_notice` moved into the `Cookie`), cookie restore in
  `recv_open_syn` (`ext_drop_notice: cookie.ext_drop_notice`),
  and the final config population.

* `cookie.rs` — `Cookie::ext_drop_notice: ext::drop_notice::
  StateAccept`, encoded/decoded last (appended per the
  minimise-diff-footprint discipline), and included in
  `Cookie::rand()` for the round-trip test.

### State carrier

* `TransportConfigUnicast::is_drop_notice_supported: bool` —
  the negotiated value, populated at handshake completion by
  both `open.rs` and `accept.rs`.
* `TransportUnicastTrait::is_drop_notice_supported(&self) -> bool`
  — default impl reads `self.get_config().
  is_drop_notice_supported`. Universal + Lowlatency both back
  their state on the config so neither needs an override.
* `MockTransportUnicastInner::is_drop_notice_supported:
  AtomicBool` — override for the mock (whose `get_config()`
  panics). `set_drop_notice_supported(v: bool)` setter for
  test-time flips. All three constructors seed the field to
  `true` (production parity).
* `TransportUnicast::is_drop_notice_supported() -> ZResult<bool>`
  — public accessor on the outer type, mirrors `is_shm` /
  `is_qos` in shape.

### Router-side gate

At `Gateway::new_transport_unicast` (patch 0051 landed
`spawn_drop_notice_wire_flush`, patch 0052 gated on
`Some(cadence)`, patch 0053 adds the peer-capability half):

```rust
let peer_supports_drop_notice = transport
    .is_drop_notice_supported()
    .unwrap_or(false);
// ...
if let Some(cadence) = flush_cadence {
    if peer_supports_drop_notice {
        face.spawn_drop_notice_wire_flush(cadence);
    } else {
        tracing::debug!(
            target: "zenoh::dropnotice",
            "M36: peer did NOT advertise SupportsDropNotice — skipping spawn",
        );
    }
}
```

The AND composition covers all four states:

| M35 cadence | M36 peer bit | Spawn? |
| :--- | :--- | :---: |
| `Some(_)` | true | yes |
| `Some(_)` | false | no |
| `None` (cadence 0) | true | no |
| `None` (cadence 0) | false | no |

The receive-side hook installation (`install_drop_notice_delivery`)
is unchanged — receive is cheap (only decodes frames someone else
already sent) and symmetric with the M35 "cap-negotiation opt-out
belongs on the emit side" note.

### Backward compatibility

* M34/M35 wire semantics preserved. A pair of M35 peers (built
  before M36) each does NOT send `SupportsDropNotice`; on the
  receive side, `recv_init_syn` / `recv_init_ack` narrow the
  state to `false`, and the router-side gate skips the spawn.
  Zero wasted wire bytes on those connections — but also no
  drop-notice OAMs flowing (the receiver would not have decoded
  them anyway pre-M35, and pre-M34 they had no OAM_DROP_NOTICE
  id at all).
* A pair of M36+ peers both advertise the bit → gate unblocks
  → wire behaviour matches the M35 cadence config exactly.
  Pre-M36 M34/M35 tests pass **unchanged** because:
  * The mock's `set_drop_notice_supported(true)` default
    preserves the "capable peer" assumption every M35 test
    implicitly made.
  * Real M34/M35 code paths that construct `TransportConfigUnicast`
    (Universal + Lowlatency + broken/mock in `test_helpers`) all
    seed the new field to `true` via the establishment FSM's
    initial state.
* Extension ids are self-tagged in the codec's while-loop match;
  the `_ => extension::skip(...)` arm handles unknown ids.
  Pre-M36 peers that receive an unknown ext id 0x9 skip it
  silently — same treatment as any other extension they don't
  recognise. No `Close` reason triggered, no handshake failure.

## Verification

### Rust integration tests

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib --features "test unstable" \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **17 passed** (5 M33 + 4 M34 + 5 M35 + 3 M36).

M36 new tests:

* `m36_capable_peer_spawns_flush_task` — positive path.
  Default cadence (`Some(250ms)`) + capable peer
  (`drop_notice_supported(true)` on `pub_face`, which is where
  the M20 drops attribute) → OAM_DROP_NOTICE lands on
  `pub_face.recorder()` within a 600ms window. Locks in the
  "gate is fully open" state.
* `m36_non_capable_peer_suppresses_spawn` — M36 half off.
  Default cadence + `drop_notice_supported(false)` on
  `pub_face` → **no** OAM on the recorder. Also asserts the
  M18 drops counter DID bump — the gate only silences the
  wire flush, not the local accounting.
* `m36_capable_peer_with_zero_cadence_still_no_spawn` — M35
  half off, M36 half on. Cadence `Some(0)` +
  `drop_notice_supported(true)` on `pub_face` → **no** OAM.
  Proves M35's `cadence=0` disable path still wins after M36
  added a second suppression path on the same call site.

### Codec round-trip

```
cargo test --manifest-path upstream/zenoh/commons/zenoh-codec/Cargo.toml
```

Output: **53/53 passing** (includes `codec_init_syn`,
`codec_init_ack`, `codec_cookie` — all three exercise the new
`ext_supports_drop_notice` field with random Some/None
presence per iteration).

### Full `cargo test -p zenoh --lib --features "test unstable"`

**126 passed; 0 failed; 0 ignored** — the M35 baseline was 123,
the 3 new M36 tests are the entire delta.

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean, no new warnings.
* `wasm32-wasip2` (`--no-default-features --features
  link-memory`) — clean; the new field flows through the same
  code paths and is a plain `bool`.

### Wasm regen

`bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`
regenerated as follows:

* `session.core3.wasm`: 2,097,512 → 2,106,409 bytes (+8,897
  bytes) — the extension type + FSM plumbing + gate all survive
  wasm-opt.
* `.baseline-hash` refreshed to
  `fb7b1925fab31887d519ce838c597bc072d48558a7ec116bebfed7a02df05e3d`.
* Other core wasm modules (`.core.wasm`, `.core2.wasm`,
  `.core4.wasm`) unchanged.

WIT unchanged — capability negotiation is entirely on the wire
below the WIT boundary; consumers of the wasm session component
see no surface delta.

### Baseline preservation

All baselines pass unchanged:

* `scripts/m33-dropnotice-e2e.sh` — Phase A now asserts on 17
  tests (was 14 in M35); the added canary is
  `grep -q "SupportsDropNotice" upstream/zenoh/commons/
  zenoh-protocol/src/transport/init.rs`.
* Other baselines from the M35 doc (m11, m21, m22, m23, m25,
  m27, m29, m30) are wire-behaviour-invariant under M36
  because the mock harness's default preserves the "capable
  peer" assumption they make — no test in that set uses the
  new `.drop_notice_supported(false)` override.

## M37-followup

Two loose ends surface as M37-scope work:

1. **Live-retune of already-spawned per-face flush tasks.**
   Carried over from the M35 doc — still relevant, and now
   composed with the M36 gate. When the peer capability flips
   MID-connection (rare — capability is settled at handshake
   time and does not renegotiate), or when the operator flips
   `observability.drop_notice_cadence_ms` live, the currently-
   spawned tasks retain their spawn-time cadence. Retuning
   would need either a per-task control channel or an
   `Arc<AtomicU64>` cadence slot on `FaceState`. The `Arc<
   AtomicU64>` approach matches the M27 "resize in place on
   live faces" discipline.

2. **Wire-encoded gate-audit OAM.** The M36 debug-log emitted
   on the "peer non-capable, spawn skipped" branch is
   observable only via `RUST_LOG=zenoh::dropnotice=debug`;
   there is no operator-facing metric for "how many faces am
   I suppressing wire-flush on right now?" A router-side
   counter (`FaceState::drop_notice_wire_gated_reason:
   AtomicU64` with a tri-state enum: Off / OnCapable /
   OffNonCapable / OffCadenceZero) would give the operator a
   pre-flight sanity check without leaning on log tails. Ties
   into the M22 observability config surface.
