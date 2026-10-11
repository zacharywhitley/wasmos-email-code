# tegmentum:piper-actor — Piper-on-Girder Phase 2 pipeline WIT

The five-actor pipeline design commitment for
[`docs/spec/piper-on-girder.md`](../../docs/spec/piper-on-girder.md)
§9. Defines the WIT surface each actor exports (payload types) + a
composition world per actor + a top-level `driver` world that wires
the pipeline.

## Actor graph

```
                 ┌───────── phonemize ─────────┐
                 │                             │
  driver ──text──►  phonemize → id-build → warm-  ──audio-chunks──► driver
                 │              (pool of N)     │
                 └────────────────  │  ────────┘
                                    ▼
                             stitcher (order + concat)
```

## What each actor owns

| Actor | Kind | State | WIT |
|---|---|---|---|
| **driver** | loop | pipeline orchestration, splits text into sentences | `driver`, imports the four siblings |
| **phonemize** | turn | none (espeak-ng is stateless) | `phonemize`, no host imports |
| **id-build** | turn | phoneme→id lookup table | `id-build`, no host imports |
| **warm-session** | turn | one loaded ORT session | `warm-session`, imports `host:onnx-runtime` |
| **stitcher** | loop | ordered chunk buffer keyed by sentence-id | `stitcher`, no host imports |

## Payload wire format

Girder mailboxes carry `message.payload: list<u8>`. Every actor here
interprets those bytes as length-prefixed CBOR of the `request` /
`reply` variant its interface declares. `ciborium` is already in the
tree; if the round-trip cost shows up in the 200 ms budget the pilot
targets, we drop to bincode. Same wire the Phase 1 Warm-Session actor
uses today at `crates/warm-session-actor/`.

## Bulk audio via SIR

PCM audio doesn't ride the mailbox. Warm-Session actors write finished
chunks into SIR (Shared Immutable Region) handles + emit only the
region id (`audio-region: option<u32>`) in the reply variant. The
stitcher reads via the SIR handle + emits a fresh region carrying the
concatenated audio. Zero-copy across actor boundaries. Per §9 + Girder
ADR-19.2 two-plane pattern (control = mailbox, bulk = SIR).

Small-audio fallback (`audio-inline: list<f32>`) stays available for
sentences whose PCM is small enough that the SIR round-trip costs
more than the inline copy — the driver flips per-message.

## Ownership split

This directory ships **the WIT and nothing else**. The runtime
implementation is not shipped from here; consumers pull the WIT
via cargo-component + wit-bindgen. Planned Rust crates (all under
`crates/`, matching the Phase 1 shape at
`crates/warm-session-actor/`):

- `phonemize-actor/`
- `id-build-actor/`
- `warm-session-actor/` — already shipped (Phase 1)
- `stitcher-actor/`
- `driver-actor/`

Each is a `cargo component build`-shaped crate that exports its
matching world. The driver's native runner (a wasmtime + Girder
consumer) lives at `crates/piper-actor-driver/` per the Phase 1
spec §11 layout.

## Layout

```
wit-packages/
  tegmentum-piper-actor/
    wit/
      piper-pipeline.wit   — the package definition (source of truth)
    README.md              — this file
```

## Relationship to Phase 1

Phase 1's `crates/warm-session-actor/wit/world.wit` predates this
package — it uses Girder's generic turn-actor lifecycle
(`import girder:actor/host; export girder:actor/turn`) with CBOR-
encoded payloads flowing through the mailbox as opaque bytes. The
`warm-session-messages` interface in this package IS the type
definition for that opaque payload — Phase 2's shipping consumers
still speak `girder:actor/turn` on the outer surface; this package
just gives their payload types a WIT-visible shape so downstream
tooling (a wac composer, an eyeball on `wasm-tools component wit`)
can see the actor graph.

The existing Phase 1 crate keeps its WIT unchanged; Phase 2's
`warm-session-actor` sibling (or an update to the same crate) will
declare both the outer turn-actor world AND import this package's
`warm-session-messages` for the payload typing.
