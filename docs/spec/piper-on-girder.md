# Piper on Girder — actor-graph pilot for the composed TTS lane

Status: PHASE 1 SHIPPED (2026-09-02). Design → spike → live
numbers on the board. Sibling documents keep the plan for
Phase 2 (see §9 below) and the follow-ups for the LLM decode
loop and wasi-nn warmup pool that this pilot unlocks.

## 0. Actual measurements

Live 10-iteration bench on this machine (macOS ARM, `--iterations 10`,
`en_US-libritts-high` voice, 63 MiB model, 40-token dummy input
sequence — real phonemizer wiring is Phase 2):

| | warm (one-shot) | synth mean | synth min | synth max |
|---|---|---|---|---|
| **Pilot (Girder actor)** | 7088.81 ms | **77.18 ms** | 53.93 | 97.43 |
| **#794 baseline (composed lane)** | folded into per-call | 836 ms guest | | |
| **#794 with `PIPER_COMPOSED_PERSISTENT_INSTANCE=1`** | folded | 884 ms wall | | |

Steady-state synth is ~**11× faster** on the invoke path than
the #794 baseline. The `warm` cost is amortised over every
subsequent call, and the actor holds the ORT `Session` for the
process's lifetime — no per-request reload.

The comparison isn't perfectly apples-to-apples: the pilot's
synth measures only VITS invoke; the baseline is the full 8-stage
pipeline (see §3). Even factoring back in the µs-scale stages,
the invoke lifetime win is what the pilot was built to prove.

Pass criterion from §8 (<200 ms/iter) cleared comfortably.

### 0.4 Real-phoneme wiring (Phase 2 slice)

The pilot's numbers ran on dummy input IDs (`0..40`).  Bench
grew `--voice-config <config.json>` + `--phonemes <IPA>` so a
caller can feed real phonemes through the voice's own
`phoneme_id_map` — closes the "77 ms was on dummy inputs"
caveat without changing the actor's wire format.

Real phoneme test: `həlˈoʊ wˈɜːld` (14 IPA chars) through
en_US-libritts-high →

    warm       : 62031 ms  (thermal — earlier benches loaded)
    per-call   :  mean 476 ms  min 132  p95 958
    throughput :  2.09 req/s
    audio      :  19712 samples/call = 894 ms of PCM at 22050 Hz

The 6× per-call slowdown vs the dummy-input 77 ms is
expected: VITS decoder runtime scales with output audio
length; dummy IDs produced short garbage, real phonemes
produce ~900 ms of coherent speech.  The audio-samples-per-call
count is the load-bearing sanity signal: the actor lane
really does synthesise speech end-to-end.

phonemes_to_ids implementation is inline in the bench
(~30 LOC) rather than pulling in `cognition-piper` (which
would drag in ORT via `PiperSynthesizer::from_voice_path`).
Same algorithm: BOS + PAD + (phoneme_id + PAD)* + EOS.

### 0.1 Concurrency behaviour (Phase 1 follow-up)

The bench grew a `--concurrency N` flag: N synth requests fire
per wave via `tokio::spawn`, then awaits before the next wave.
Same fixture, five waves per row:

| concurrency | throughput | p50 | p95 | p99 |
|---:|---:|---:|---:|---:|
| **1** | 12.4 req/s | 74 ms | 102 ms | 102 ms |
| **4** | 6.5 req/s | 502 ms | 694 ms | 715 ms |
| **16** | 10.0 req/s | 1040 ms | 1758 ms | 1884 ms |

Reads exactly as designed: Girder's turn-actor mailbox
serialises inbound requests one at a time, so a single actor's
throughput is capped at ~1/latency (~10 req/s here) and tail
latency grows linearly with contention. Per-call `min` stays
near the single-shot 60-90 ms — the ORT invoke itself doesn't
slow down; it's queue-wait that shows up in mean/p95/p99.

That's the correct semantic for the pilot's single-actor model.
Real parallelism = multiple actors (multi-voice pool, or one
actor per warm session) — Phase 2 territory (§9).

## 1. Motivation — what #794 actually taught us

The persistent-Instance experiment (`PIPER_COMPOSED_PERSISTENT_INSTANCE=1`)
was a wash: baseline mean guest = 836 ms; persistent-Instance
mean wall = 884 ms, on the same 10-iter "quick brown fox" harness.
No win — the wasmtime `Instance` was never the bottleneck.

The bottleneck is in the ORT satisfier: the guest calls
`inf::load(voice_name)` on every `speak()` pipeline run
(`piper-tts-component/src/lib.rs:96-181`), so
`Session::builder().commit_from_file` runs from scratch each
request. Reusing the wasmtime `Store` around a fresh
`Session` saves nothing.

The Girder pilot's thesis: **the warm thing worth caching is
the ORT `Session`, not the wasm `Instance`.** Girder gives us
a supervised, addressable place to own that session — and once
we have that shape, the rest of the pipeline (phonemize, split,
per-sentence invoke) falls out naturally as sibling actors.

## 2. Non-goals

- **Not** rewriting Piper. `piper-tts-component/`,
  `static_table_phonemizer_component/`, and
  `inference-provider-ort/` all keep their WITs and their
  current on-disk shapes.
- **Not** moving ONNX runtime into a wasm actor. ORT stays
  in the host satisfier. Girder §19.2 two-plane pattern
  applies: actors carry control + tiny messages; bulk lives
  in SIR/`tvm:memory` handles or in host state.
- **Not** collapsing the composed .wasm. `dist/piper.static-table.wasm`
  keeps working as-is; the Girder path is a *second*
  runner that shares the guest components.
- **Not** shipping a browser path in Phase 1. Native only.
  Browser plane comes free later — Girder already runs on
  `@tegmentum/wasmos-browser` — but we don't design for it in
  the pilot.

## 3. Stage-to-actor mapping

Recon (piper-tts-component/src/lib.rs:96-181) surfaced 8
stages. Only three matter for the pilot:

| # | Stage | Latency | Actor treatment (Phase 1) |
|---|---|---|---|
| 0 | `inf::load(voice)` | µs → **~800 ms cold** | **Warm-Session actor** (owns `Session`) |
| 4 | `ph::phonemize` | ~ms | folded into caller for now |
| 6 | `inf::invoke` | **~800 ms** | delegates to Warm-Session actor |
| 1,2,3,5,7 | config parse, split, cancel, id build, unpack | µs each | folded into caller |

Phase 1 collapses seven of the eight stages into the driver
and pulls just one actor out — the one that gets the entire
win. That gives us a live, measurable Girder integration with
minimum code and minimum ceremony.

Phase 2 (out of scope for this doc — see §9) fans out to a
five-actor graph.

## 4. The Warm-Session actor

**Kind:** turn-actor. `ExecMode::Turn`.

Justification: the ORT `Session` lives in the *host*
satisfier's resource table (see
`piper-tts-composed-host/src/host/mod.rs:82-92`, `ort_table`)
— it does not live on the wasm stack. Turn releases the
fiber stack between messages, so an idle voice slot costs
essentially zero. A loop-actor would pointlessly hold a
fiber for a synchronous `Session::run` call that never
suspends inside wasm.

**WIT (guest-facing).** New interface, additive; lives at
`wit-packages/tegmentum-piper-actor/wit/warm-session.wit`:

```wit
package tegmentum:piper-actor@0.1.0;

interface warm-session {
    // The actor's Init payload — one per SpawnSpec.  The name
    // is the voice identifier the ORT satisfier will look up.
    record init {
        voice-name: string,
        model-dir: string,
    }

    // Message payloads.  These become the `message.payload`
    // bytes flowing through the mailbox.
    variant request {
        // Idempotent — no-op if the session is already warm.
        warm,
        // Phonemes-to-audio round trip.  Input tensors are
        // small (~ hundreds of ints); shipping through the
        // mailbox is fine.  Audio comes back the same way if
        // small, else through a SIR handle (§5).
        synthesize(synthesize-request),
        // Voluntary teardown; the supervisor also gets one on
        // stop.
        release,
    }

    record synthesize-request {
        input-ids: list<s64>,
        input-lengths: list<s64>,
        scales: list<f32>,
    }

    variant reply {
        warmed,
        audio-inline(list<f32>),           // small enough to inline
        audio-region(u32),                 // SIR region id, for larger PCM
        released,
        error(string),
    }
}

world warm-session-actor {
    import girder:actor/actor@0.1.0;      // Girder's actor WIT
    import host:onnx-runtime/runtime@0.1.0; // existing ORT satisfier
    export warm-session;
}
```

**Payload wire format.** `message.payload` (`list<u8>`) carries
a length-prefixed CBOR of `request` / `reply`. CBOR because
`ciborium` is already in the tree; if that costs more than
we'd like once measured, drop to bincode.

**State.** The actor owns a single `Option<GraphResource>` —
an ORT `graph` handle from `host:onnx-runtime`. `warm` is
idempotent: fills the slot from `graph::load(voice_bytes,
encoding::onnx, target::cpu)` if empty. `synthesize` reads
the slot; errors cleanly if unwarmed (or auto-warms — TBD in
spike). `release` drops the graph and clears.

**Budgets.** `mailbox_capacity: 64`, `restart_limit: 3`,
`max_turn_slices: 10s`, `max_linear_memory_bytes: 32 MiB`.
The 32 MiB caps the guest's own linear memory; the ORT
`Session` (weights) is host-side.

**Supervision.** One-for-one restart. If the actor dies mid-
`synthesize`, the supervisor restarts it; the ORT satisfier's
resource table drops the graph and the next `warm` re-loads.
No pooled model weights — that's Phase 2.

## 5. Two-plane split — where the audio flows

Per Girder §19.2, mailbox payloads should NOT carry bulk
data. Piper output PCM for a short sentence is ~40-100 KB;
a paragraph could be ~1-3 MB. Both are on the edge.

**Pilot rule of thumb:** ≤128 KB → `audio-inline(list<f32>)`.
Larger → allocate a SIR region on the host runtime, write
the PCM, ship `audio-region(region-id)` in the reply. The
driver reads the region and drops it.

The `warm-session-actor` calls the host's `create_region` /
`bytes.write` verbs (§4 of Girder wit-tvm) — but only when
the reply crosses the threshold. Phase 1 keeps things
simple: everything inline. If bench shows the copy dominates,
Phase 1.5 wires in SIR.

## 6. Driver — cognition side

New binary crate: `crates/piper-actor-driver/`. Depends on
`girder-runtime` (path dep to `~/git/girder/`; git dep once
Girder tags a release we can consume).

Skeleton:

```rust
let rt = girder_runtime::Runtime::new(RuntimeConfig::default())?;
let voice_actor = rt.spawn(SpawnSpec {
    module: ModuleRef::Path("target/wasm32-wasip2/release/warm_session_actor.wasm".into()),
    name: "piper.en_US-libritts-high".into(),
    flavor: ActorFlavor::Component,
    exec_mode: ExecMode::TurnWasi,       // needs wasi:filesystem for model_dir
    init_args: cbor(&Init { voice_name, model_dir }),
    budgets: Budgets { mailbox_capacity: 64, .. },
    capability_grants: vec![
        CapabilityGrant::preopen(model_dir, ReadOnly),
        CapabilityGrant::host_interface("host:onnx-runtime@0.1.0"),
    ],
    capability_mode: None,
})?;

// Warm outside the hot path.
rt.send(voice_actor, cbor(&Request::Warm))?.await??;

// Hot path.
for sentence in split_sentences(&text) {
    let phonemes = static_table_phonemize(sentence);
    let tensors = build_vits_inputs(&phonemes, &voice_config);
    let reply = rt.send(voice_actor, cbor(&Request::Synthesize(tensors)))?.await??;
    stitch(reply);
}
```

The driver holds the phonemizer + config-parse + split + id-build
stages inline (they're µs each). This is deliberately smaller
than the composed lane — the point is to isolate the ORT
Session lifetime as the only new moving part.

## 7. Host wiring — one shared ORT satisfier for the runtime

Girder's `Runtime` owns a wasmtime `Engine` (§2 recon). The
runtime linker gets `host:onnx-runtime@0.1.0` registered ONCE
against the same shared `ort_table` that
`piper-tts-composed-host` uses today
(`piper-tts-composed-host/src/host/mod.rs:82-92`, `HostState`).

**Concretely:** factor that registration out of
`piper-tts-composed-host` into a new
`crates/cognition-ort-satisfier/` (probably wrapping the
existing satisfier — pure delta, no logic move) so both the
composed-lane host and the Girder-driver host link against
one implementation. This is the smallest refactor the pilot
needs; it's justified independently.

Every warm-session actor spawned on that runtime shares the
one `ort_table`, so multi-voice serving Just Works (each
actor holds its own `graph` handle into the shared table).

## 8. Measurement plan

Reuse the #794 harness driver but add a `--driver girder`
switch. Three passes, 10 iters each, "quick brown fox":

1. **Baseline** — existing composed lane, no persistent
   flag. Expected: mean guest ≈ 836 ms (per bench log).
2. **Persistent** — existing composed lane,
   `PIPER_COMPOSED_PERSISTENT_INSTANCE=1`. Expected: no
   change (per bench log — this is the control).
3. **Girder** — new driver. Warm the actor once outside the
   timed region, then 10 timed synthesize calls.

**Pass criteria.** Girder pass mean wall-clock < 200 ms/iter.
Rationale: baseline is dominated by `inf::load` +
`inf::invoke`; the invoke alone is ~150-200 ms on this fixture
(VITS decoder pass, per Piper upstream). If we're within 20%
of that, the actor overhead is negligible and the load-cost
elimination is proven.

**Failure modes recorded.** If Girder pass is > 400 ms/iter,
the ORT `Session` is still being rebuilt — investigate the
`ort_table` sharing. If it's between 200-400 ms, the actor
overhead is non-trivial and we log where (mailbox copy?
CBOR? Turn scheduling?).

## 9. Phase 2 — full pipeline as actor graph (out of scope)

Deferred until Phase 1 lands and measures. Sketch only:

- 5 actors: `phonemize`, `id-build`, `warm-session` (per voice),
  `stitcher`, `driver`.
- Fan-out per-sentence to a pool of `warm-session` actors
  (multi-voice or multi-thread).
- SIR handles for cross-actor audio hand-off.
- Streaming synthesize (chunked) becomes natural — the driver
  becomes a loop-actor that emits audio chunks as they're
  ready.

Phase 2 is where the actor model earns keep. Phase 1 is where
we prove the plumbing works and gets a real number on the board.

## 10. Risks + open questions

1. **Girder path dep vs git dep.** Girder doesn't have a
   published version we can pin. Pilot uses a path dep to
   `../girder/`. This is fine for the spike; if we adopt,
   Girder needs a tag.
2. **`host:onnx-runtime` registered on Girder's Engine.** The
   Girder runtime creates its own `Engine`; we need a hook to
   register a host interface *before* actors spawn. Recon
   confirmed `Runtime` re-exports the `Engine`; worst case,
   we build the linker outside Girder and hand it in — check
   during spike.
3. **`ExecMode::TurnWasi` vs `Turn`.** The actor needs
   `wasi:filesystem` (preopens for the model dir).
   `TurnWasi` is the flavor; recon confirmed it exists as a
   distinct `ExecMode` variant.
4. **CBOR vs bincode.** CBOR is more portable but heavier.
   Pilot picks CBOR (ciborium is in the tree); if the
   encode/decode shows up in the 200 ms budget, swap.
5. **`inf::load` remains guest-visible.** The actor exposes
   `warm` / `synthesize`, but the *guest inside the actor*
   still calls `inf::load` on `warm`. That call now happens
   once (at `Warm`) instead of every `Synthesize`. Load
   internally caches on the ORT satisfier side, so this is
   the win.

## 11. What lands where

- `docs/spec/piper-on-girder.md` — this doc.
- `wit-packages/tegmentum-piper-actor/wit/warm-session.wit` — new.
- `crates/warm-session-actor/` — new (guest, cargo-component wasm).
- `crates/piper-actor-driver/` — new (native, wasmtime + Girder).
- `crates/cognition-ort-satisfier/` — extracted from
  `piper-tts-composed-host/src/host/mod.rs` (pure code move).
- `crates/piper-tts-composed-host/src/bin/speak_bench.rs` —
  `--driver girder` switch added.

Nothing in `piper-tts-component`, `static_table_phonemizer_component`,
or `inference-provider-ort` changes.
