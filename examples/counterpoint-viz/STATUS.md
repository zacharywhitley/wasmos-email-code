# CounterPoint execution visualizer — status

State of the visualization work against the spec's §51
acceptance criteria and §49 phase plan.

## §51 acceptance criteria (12)

| # | Criterion | Status |
|---|-----------|--------|
| 1 | Substrate exposes telemetry without coupling to computation progress | ✓ `converge-core::telemetry` with NoopSink default (ZST, compiles away) |
| 2 | Browser via WasmOS connects to that telemetry source over the private network | **deferred (Phase 3)** — no live-transport yet; file-based load only |
| 3 | Vertices in stable circular positions | ✓ fixed layout, spec §4.1 formula |
| 4 | Messages visibly travel between source and destination | ✓ animated Bezier chords with moving pulse head |
| 5 | Receipt, suppression, activation, collect, state change visually distinct | ✓ per-kind pulses + colour palette |
| 6 | Quiescence apparent | ✓ hush overlay + header badge |
| 7 | Pause + replay | ✓ play/pause, step, 0.01×–10× speed, restart |
| 8 | Vertex + message inspection | ✓ inspector panel; click-through hit-testing |
| 9 | Cross-worker communication identifiable | ✓ distinct chord colour + worker arc + legend |
| 10 | Lost telemetry clearly reported | ✓ sequence-gap detection + LOSS badge + counter |
| 11 | Saved trace reproduces execution offline | ✓ JSON load/save round-trip; real V2-G capture verified |
| 12 | Enable/disable doesn't change correctness | ✓ NoopSink; V2-C-K substrate tests unchanged with sink attached |

**11 of 12 criteria are met.** Criterion #2 (WasmOS live
transport) requires spec §49 Phase 3 which was explicitly
out of scope for this session (spec §50 "Do not wire
CounterPoint or WasmOS yet").

## §49 phase plan

| Phase | Description | Status |
|-------|-------------|--------|
| 1 | Local trace viewer | ✓ complete |
| 2 | Live local telemetry | **partial** — capture path exists; live streaming from a running process not wired |
| 3 | WasmOS/WireGuard connectivity | deferred |
| 4 | V2 semantic instrumentation | ✓ complete — every event kind spec §7.1-7.17 emitted |
| 5 | Distributed-worker view | ✓ complete — worker arcs, cross-worker chord colour, per-worker sequence tracking |

## Slices landed this session

Preceded by Phase 1 (Section 50 slice) in the initial commit
`2a003d7`. Slices A-F extended it:

| Slice | Landed | Purpose |
|-------|--------|---------|
| A | `9bc16ee` | Trace file load/save + drag-drop + URL param + save button |
| B | `9bc16ee` | Vertex + message inspector with hit-testing |
| C | `9bc16ee` | Two-worker fixture + cross-worker visualization + worker arcs |
| D | `9bc16ee` | Telemetry-loss detection (sequence gaps) |
| E | (sibling repo) | converge-core `TelemetrySink` trait + `NoopSink` + `BufferedSink` |
| F | `846199f` + sibling | End-to-end round-trip: V2-G substrate execution → JSON → browser replay |

## What comes next

The two remaining pieces of the Phase-1-through-Phase-5 spec:

**Phase 2 completion — live local telemetry.** A CounterPoint
runtime with a `NetworkTelemetrySink` (or SSE / WebSocket
transport) plus a browser subscriber that follows the
ingestion head. Everything upstream of transport is ready:
sink trait, event schema, JSON encoding, browser event-store.

**Phase 3 — WasmOS/WireGuard.** Replace the transport under
the same subscription interface. Spec §10 explicitly frames
this as pluggable; the visualization architecture doesn't
depend on a particular transport implementation.

Phase 2 could reasonably ship next; Phase 3 is a larger
integration project involving the WasmOS SDK boot flow.

## Tests

- Browser: `node src/__tests__/reducer.test.mjs` — 11 tests.
- Substrate (sibling repo `signalcollect-wasm`):
  `cargo test --release -p converge-core --lib` — 26 tests,
  including telemetry unit tests.
- End-to-end round-trip: `cargo test --release -p
  converge-experiment --test capture_v2g_trace` writes a real
  V2-G trace into `public/traces/v2k-live.json`, the browser
  loads it via the fixture selector.

## Discipline held

- No PSL; no direct-runtime coupling in the browser.
- The substrate did not learn any visualization concepts —
  events are semantic facts (§4.2, §52); the interpretation
  is browser-side.
- NoopSink verified as zero-cost — V2-C-K experiments run
  bit-identically with the trait present.
