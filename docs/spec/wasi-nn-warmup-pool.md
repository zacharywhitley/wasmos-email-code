# wasi-nn Warmup Pool — actor-graph pilot for trilateral+ inference

Status: PHASE 1 SHIPPED (2026-09-03). Second consumer of
the Girder actor pattern in cognition after Piper-on-Girder
(`docs/spec/piper-on-girder.md`). Same Warm-Session shape,
different workload; multi-model instead of single-voice.

## 0. Actual measurements

30-iter bench on this machine (macOS ARM), ORT lane,
MobileNetV2 (NCHW, 14 MiB) + EfficientNet-Lite4 (NHWC, ~50
MiB), bus.jpg fixture:

| pass | mean | min | p50 | p95 | throughput |
|---|---:|---:|---:|---:|---:|
| MobileNetV2 solo c=1 | 55 ms | 36 | 49 | 79 | 17.5 req/s |
| EfficientNet-Lite4 solo c=1 | 69 ms | 50 | 58 | 111 | 14.3 req/s |
| Multi-model c=2 (interleaved) | 98 ms | **34** | 73 | 237 | 13.2 req/s |

Two-actor pool routes each model's requests to its own
actor; the ORT satisfier's per-session `Arc<Mutex<Session>>`
lets those runs execute concurrently. The `min = 34 ms`
on the multi-model pass is below either solo min (36 / 50),
confirming the satisfier releases parallelism — a pure-
sequential run would floor at the slower solo min. Full
2× speedup doesn't land at default settings because ORT
creates a thread pool per session sized to CPU count;
two sessions oversubscribe the same cores. **Follow-up
landed same session (§0.2)** — env-var driven per-session
thread cap in the satisfier lifts throughput +31% and cuts
p95 -35% by right-sizing the pools.

Warm cost first-touch: 1.1-8.2 s per model (variance
dominated by macOS thermal + brew-installed ORT dylib
resolution); one-shot per unique `(path, encoding)` — the
actor holds the graph for the process's lifetime.

Top-1 sanity: bus.jpg → MobileNetV2 label 734, EfficientNet-
Lite4 label 654 ("minibus"). Both classify meaningfully.

### 0.2 Per-session thread cap (follow-up)

`cognition-ort-wasmos-satisfier` grew two env-var knobs:
`ORT_INTRA_THREADS` (parallel-op work) + `ORT_INTER_THREADS`
(inter-op parallel-execution mode).  Set before `Runtime::new()`
and every subsequently-loaded session gets the cap.  Rebench,
same fixture, same 30-iter multi-model c=2 interleaved run:

| `ORT_INTRA_THREADS` | mean | p50 | p95 | throughput |
|---|---:|---:|---:|---:|
| default (12) | 67 ms | 70 | 106 | 24.0 req/s |
| 6 | 64 ms | 65 | 90 | 25.2 req/s |
| **4** | **52 ms** | **54** | **70** | **31.5 req/s** |

Setting 4 (from CPU-count-12) delivers **+31% throughput**
and **-35% p95** on the interleaved cross-model workload —
the pool is finally parallel at the workload level, not just
the satisfier layer.

Rule of thumb for multi-model deployments: set
`ORT_INTRA_THREADS ≈ max(1, cpus / expected_concurrent_models)`.
`INTER_THREADS` defaults to 1 (sequential execution mode)
which is fine for most single-graph workloads; only bump it
if the graph has enough parallel-execution branches to
amortise the extra threads.

### 0.3 Execution-provider sweep (macOS ARM)

The satisfier honors `ORT_EP=xnnpack|coreml|<empty>` at
`session::load` time.  Same fixture, 20-iter c=1 mobilenet
solo + 10-wave c=2 multi-model interleaved:

| ORT_EP | c=1 mean | c=1 p95 | c=1 throughput | multi c=2 throughput |
|---|---:|---:|---:|---:|
| default (CPU) | 61 ms | 90 | 16.0 req/s | 20.3 req/s |
| xnnpack | 84 ms | 154 | 11.8 | 10.1 |
| **coreml** | **46 ms** | **59** | **21.1** | **19.2** |

**CoreML + actor pool = near-linear cross-graph parallelism**:
c=2 multi throughput is 91% of c=1 solo throughput per
actor (19.2 / 21.1), because CoreML dispatches to the
Neural Engine and doesn't compete for CPU cores at all —
no oversubscription, no thread-cap tuning needed.

**XNNPACK confirms the [[xnnpack_per_invoke_overhead]]
memory**: 25-35% slower than default on both solo and
multi passes.  The actor pool can't fix per-invoke thread-
pool wake overhead — that's inside XNNPACK's own runtime,
below the layer the mailbox operates on.  For Apple
Silicon deployments the recipe is `ORT_EP=coreml`; for
Linux/x86 where CoreML isn't available, `xnnpack` remains
the right delegate hint but its win comes from single-
graph throughput on capable hardware, not from concurrent
multi-model dispatch.

## 1. Motivation — what the guest LRU actually costs

`wasi-nn-image-classify-smoke/src/lib.rs:78` carries a
`thread_local! GRAPH_CACHE` — a 4-entry vec of loaded ORT
graphs, keyed on `(path, len, encoding)` (`:87`), managed
insert-front / evict-tail (`:428`). The `classify-batch` WIT
verb (`wit/world.wit:90`) drives per-image classification;
`INFLECT_BATCH_IMAGES` (:526) + `INFLECT_INNER_RUNS` (:580)
are the env-var knobs for batch sweep.

The cache lives *inside the guest wasm*. Two consequences:

1. **Cap is arbitrary.** 4 entries is fine for a demo, tight
   for real multi-model serving. Growing it means guest heap
   pressure; the graph objects are opaque handles into the
   host's session table, but the wasm-side wrapper still
   occupies guest memory.
2. **LRU decisions are guest-scoped.** A second guest
   instance running concurrently on the same host doesn't
   share the cache — each pays load cost separately.

Girder's actor model reframes both. Each unique
`(path, encoding)` becomes an actor identity; Girder's
per-runtime actor registry replaces the guest LRU; a second
guest that names the same actor reuses the same warm graph
via `Runtime::call` — cross-instance sharing for free.

Same thesis as the Piper pilot: *the warm thing worth
caching is the underlying `Session`, not the wasm
`Instance`.* Piper cached one Session; wasi-nn caches N.
The pattern is the same actor; the operator is Girder's
`ActorName`.

## 2. Non-goals

- **Not** re-implementing the wasi-nn spec at the actor
  boundary. Actor's WIT is cognition-internal.
- **Not** porting all 4 satisfiers to wasmos-native in the
  first slice. Pilot is ORT-only — `cognition-ort-wasmos-
  satisfier` already exists (shipped 2026-09-02 in the
  Piper pilot). LiteRT + ExecuTorch ports are Phase 2.
- **Not** touching `wasi-nn-image-classify-smoke.wasm`
  itself. That component keeps working under
  `wasi-nn-native-host` as-is. This lane is a *second*
  runner sitting alongside.
- **Not** unifying the classify-batch semantics right away.
  The batch verb stays in the smoke guest; the actor-driver
  bench works one image at a time, mailbox-serialised
  (concurrency is validated separately — see §7).

## 3. Warm-Model actor

**Kind:** turn-actor. `ExecMode::TurnWasi`. Identical shape
to `warm-session-actor` from the Piper pilot — this really
is the same pattern.

**WIT** — new package
`wit-packages/tegmentum-classify-actor/wit/warm-classify.wit`
(mirror of `warm-session.wit`):

```wit
package tegmentum:classify-actor@0.1.0;

interface warm-classify {
    // Init args are the raw ONNX model bytes (driver reads
    // model.onnx and passes it verbatim).  Same shape as
    // Piper's warm-session-actor init.
}

world warm-classify-actor {
    import girder:actor/host@0.1.0;
    import host:onnx-runtime/runtime@0.1.0;
    export girder:actor/turn@0.1.0;
}
```

**Message shape** — hand-framed LE, no serde deps (Piper
pattern):

```text
classify request payload:
  u32       image_len
  u8  * n   image_bytes   (JPEG/PNG/raw HWC — pre-decode is
                            actor's responsibility, or the
                            driver decodes and sends tensor
                            bytes — TBD in spike)

classify reply payload:
  u32       label_count
  for each label:
    u32     label_id
    f32     score

warm / release: empty payload both ways.
```

**State.** `Option<GraphResource>` — the ORT graph handle
from `host:onnx-runtime`. `warm` loads once; `classify`
runs; `release` drops. Idempotent + auto-warms on first
classify.

**Budgets.** `mailbox_capacity: 64`, `restart_limit: 3`,
`max_turn_slices: 10s`, `max_linear_memory_bytes: 64 MiB`
(higher than Piper's 32 MiB because classify images
transit).

## 4. Actor registry — the pool

The `wasi-nn-actor-driver` (new native crate) holds a
`HashMap<(PathBuf, Encoding), ActorName>`. On a classify
request:

1. Compute the key.
2. Look up — miss → spawn a fresh actor named `hash(key)`
   with model bytes as init_args. Store the name.
3. Send `warm` if the actor is fresh, then `classify(image)`.
4. Return the reply's label list.

Cross-instance sharing: two callers with the same
`(path, encoding)` route to the same actor and share the
warm graph. That's the actor-model version of a graph
cache — the identity of the cache slot IS the actor.

**Eviction.** `Driver::with_capacity(wasm_path, cap)` —
`cap = 0` (or `Driver::new`) is the pilot's original
unbounded pool; `cap > 0` bounds the pool to that many
warm actors via a MRU-first `Vec` (linear scan on lookup,
fine for pools of ~4-16). On a miss that would push over
`cap`, the LRU tail is evicted via `Runtime::stop_actor`.
`--pool-cap N` on the bench binary exposes the knob.

The thrash cost is real: same fixture, same 10-wave × c=2
multi-model interleaved run, only the cap changes:

| cap | wall | throughput | final pool size |
|---:|---:|---:|---:|
| 0 (unbounded) | 0.99 s | 20.3 req/s | 2 |
| **1** | **31.4 s** | **0.64 req/s** | 1 |

Cap=1 with a 2-model workload evicts + respawns + warms on
every model switch — each switch pays the ~5 s
efficientnet cold-warm cost. 32× throughput collapse
measured; that's exactly the "your pool is smaller than
your working set" antipattern the cap is designed to
surface loudly instead of silently OOMing.

**Concurrency vs the pool.** Per the Piper concurrency
sweep (`docs/spec/piper-on-girder.md §0.1`), one actor
serialises turns → throughput = 1/latency. For wasi-nn,
that means: within one graph, concurrent classify requests
queue at the mailbox. *Across* graphs — different actors,
different warm sessions, one shared ORT satisfier — you
get true parallelism. That's the pool's actual win over
the current LRU (which is single-threaded via
`thread_local!`).

## 5. Two-plane split

Same as Piper §5: mailbox carries control + tiny messages
(image bytes at ≤128 KB); larger payloads use SIR handles.
Pilot inlines everything.

Image decode: JPEG/PNG parsing happens on the driver side
(Rust `image` crate — already a dep), the tensor bytes
land in the classify request. Keeps the guest actor
minimal (no image-crate wasm build).

## 6. Native driver — cognition side

New binary crate: `crates/wasi-nn-actor-driver/`. Depends
on `girder-runtime` + `cognition-ort-wasmos-satisfier`.

Skeleton (nearly verbatim from `piper-actor-driver`):

```rust
let rt = girder_runtime::Runtime::new()?;
rt.add_host_imports(cognition_ort_wasmos_satisfier::ort_host_imports());

let mut pool: HashMap<(PathBuf, Encoding), ActorName> = HashMap::new();

for request in requests {
    let key = (request.model_path.clone(), request.encoding);
    let name = pool.entry(key).or_insert_with(|| {
        let name = ActorName::new(format!("classify:{}", hash(&request)));
        let bytes = std::fs::read(&request.model_path)?;
        rt.spawn(SpawnSpec {
            module: ModuleRef::Path(WARM_CLASSIFY_ACTOR_WASM.into()),
            name: name.clone(),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::TurnWasi,
            init_args: bytes,
            budgets: Budgets::default(),
            ..Default::default()
        })?;
        rt.call(&name, "warm", vec![])?;
        name
    });
    let reply = rt.call(&name, "classify", encode(request.image)).await?;
    let labels = decode(reply)?;
}
```

## 7. Measurement plan

Reuse the pattern from Piper §8. Three passes on the same
smoke fixture (imagenet class-index labels, a canonical
YOLO / MobileNet ONNX):

1. **Baseline** — existing `wasi-nn-image-classify-smoke`
   under `wasi-nn-native-host`, `INFLECT_INNER_RUNS=1
   INFLECT_BATCH_IMAGES=N`. Records mean/p50/p95/p99 per
   image with the guest 4-entry LRU.
2. **Actor pool** — new `wasi-nn-actor-driver` on the same
   fixture, same image count. Adds warmup-cost one-shot,
   then N classify calls through one actor.
3. **Concurrent actor pool** — driver with a
   `--concurrency N` flag (Piper §0.1 pattern). Fires N
   classify requests in parallel against one actor;
   measures throughput + tail latency. Repeats across
   `--pool-size M` if a second model fixture is available
   (proves cross-graph parallelism).

**Pass criteria.**
- Per-call classify latency under actor pool within ±10%
  of the baseline steady-state (proves actor overhead is
  negligible).
- Cross-graph throughput scales with pool size (proves
  multi-actor parallelism, if second fixture is on disk).
- p99 under `--concurrency` grows linearly with N,
  matching Piper's shape.

## 8. Phase 2 — full 4-lane pool (in-flight)

### 8.1 LiteRT lane (shipped)

`cognition-litert-wasmos-satisfier` (~300 LOC) +
`warm-classify-litert-actor` (mirror of the ORT actor)
land the second lane.  Wraps `litert-runtime-native`'s
`BenchSession` (a clean Rust API around the TFLite C FFI)
via wasmos `HostImports`.  Pilot scope: default signature
only (empty string), single float32 input, single output;
multi-signature returns `invalid-input` at the satisfier
boundary.

Same driver, add `--features litert` and set
`LITERT_LIB_DIR` at build time.  Both satisfiers register
on one `Runtime`; actor picks its lane via which
interface its wasm imports.

### 8.2 Cross-engine c=1 solo comparison (macOS ARM)

Same bus.jpg fixture, MobileNetV2 model in each engine's
native format:

| Engine | c=1 mean | c=1 p95 | throughput |
|---|---:|---:|---:|
| ORT default (CPU) | 61 ms | 90 | 16.0 req/s |
| ORT XNNPACK | 84 ms | 154 | 11.8 |
| ORT CoreML | 46 ms | 59 | 21.1 |
| **LiteRT interpreter** | **34 ms** | **37** | **29.2** |

LiteRT's TFLite runtime is leaner than ORT — beats every
ORT EP on this hardware, with dramatically lower variance
(min 32 / max 38 vs. ORT default 38 / 107).  For pure
MobileNetV2 inference on Apple Silicon the deployment
ranking is: **LiteRT interpreter > ORT CoreML > ORT
default > ORT XNNPACK**.

### 8.3 ExecuTorch lane (live — fastest of all four)

`cognition-executorch-wasmos-satisfier` +
`warm-classify-executorch-actor` complete the trilateral+
wiring.  Third `--features executorch` on the driver
enables the third lane alongside ORT + LiteRT under the
same `Runtime`.

Uses `executorch::module::Module` (tempfile-backed since
the crate's `Module::new` takes a path, not bytes).  Same
per-session `Arc<Mutex<Module>>` pattern as LiteRT.  Same
default-method (empty string = `"forward"`) pilot scope.

**XNNPACK backend link.**  `executorch-sys` 0.12.0's own
`build.rs` links only `libexecutorch` + `libexecutorch_core`,
so `.pte` programs that reference XNNPACK subgraphs
load-but-fail-at-execute with `Backend XnnpackBackend is
not registered`.  Fix landed same session: this crate's
own `build.rs` enumerates + links the six extra archives
`libxnnpack_backend.a`, `libXNNPACK.a`,
`libxnnpack-microkernels-prod.a`, `libpthreadpool.a`,
`libcpuinfo.a`, `libextension_threadpool.a`,
`libkleidiai.a`, with `+whole-archive` on the wrapper +
threadpool so their `ET_BACKEND_REGISTER` static
initialisers actually run.  Emits nothing when the
archives aren't present (satisfier compiles as before).
Follow-up: upstream to `executorch-sys` as an
`xnnpack-backend` feature.

Bench (20 iters c=1, bus.jpg, mobilenet_v2.pte with
XNNPACK subgraphs):

    warm       :  812 ms
    per-call   :  mean 28.6 ms  min 26.4  p95 33.3
    throughput :  34.7 req/s
    top-1      :  label 654

**Fastest of all four engines** on this workload —
ExecuTorch's .pte is pre-partitioned at export time so
XNNPACK gets the graph pre-carved, no runtime partitioning
overhead (vs ORT's per-invoke delegation).

### 8.4 Cross-engine c=2 (ORT + LiteRT, one Runtime)

Same driver, `--wasm2` swaps lane 2's actor from ORT to
LiteRT.  Same Runtime, both satisfiers registered, per-key
actor spawn.  Interleaved 10-wave c=2 run, same bus.jpg:

| pass | mean | min | p95 | throughput |
|---|---:|---:|---:|---:|
| ORT solo c=1 (baseline) | 61 ms | 38 | 90 | 16.0 req/s |
| LiteRT solo c=1 (baseline) | 34 ms | 32 | 37 | 29.2 req/s |
| Same-engine multi c=2 | 98 ms | 34 | 237 | 20.3 req/s |
| **Cross-engine c=2 (ORT+LiteRT)** | **37 ms** | **31** | **45** | **48.7 req/s** |

**48.7 req/s ≈ 16 + 29 = sum of solo throughputs.**  ORT
and LiteRT don't share a thread pool, so they dispatch
truly in parallel — wave wall-clock (~40 ms) ≈ the slower
engine's single-shot latency, not the sum.  Multi-engine
deployment nearly doubles throughput over same-engine
multi and is 3× faster than ORT alone.

Top-1 sanity: bus.jpg → LiteRT label 655, ORT label 734.
Both classify meaningfully; each engine sees only its
own model.

**Deployment recipe** for maximum single-node inference
throughput: partition the workload across engines
(reserve LiteRT for the models where it's fastest, ORT
for the rest), spawn per-engine actors under one
Runtime, let the cross-engine parallelism go.  The
[[xnnpack_per_invoke_overhead]] rule of thumb changes
under this pattern — even engines with per-invoke
overhead contribute to aggregate throughput because
they run in parallel with a leaner engine's work.

### 8.5 Triple cross-engine (ORT + LiteRT + ExecuTorch, one Runtime)

Same driver + `--wasm3`/`--model3`/`--image3` for a third
lane.  All three satisfiers registered, per-key wasm
routing.  10-wave × c=3 interleaved (slot % 3 rotates
through ORT / LiteRT / ExecuTorch), same bus.jpg:

| pass | mean | min | p95 | throughput |
|---|---:|---:|---:|---:|
| ORT solo c=1 | 61 ms | 38 | 90 | 16.0 req/s |
| LiteRT solo c=1 | 34 ms | 32 | 37 | 29.2 req/s |
| ExecuTorch solo c=1 | 29 ms | 26 | 33 | 34.7 req/s |
| Same-engine multi c=3 | 64 ms | 34 | 120 | 37.1 req/s |
| **Triple cross-engine c=3** | **43 ms** | **34** | **52** | **61.3 req/s** |

**61.3 req/s = 77% of the ideal parallel sum**
(16+29+35=80).  Nearly-linear cross-engine scaling across
three engines under one Runtime.  **65% more throughput
than same-engine c=3** at identical concurrency — the
diversity-of-engines win.

Slightly less than the 91% ORT+LiteRT achieved (§8.4)
because all three engines now compete for CPU
resources — ExecuTorch's XNNPACK threadpool, ORT's
default pool, LiteRT interpreter — but the win is still
substantial and the trilateral+ pool pattern delivers on
its promise.

**Top-1 sanity** on bus.jpg across all three engines:
ORT label 734, LiteRT label 655, ExecuTorch label 654.
All three ImageNet MobileNet flavors classify to
bus-category labels; each engine sees only its own
model.

### 8.6 OpenVINO lane (live — narrowly the fastest)

Fifth lane, closes the trilateral+ story into "quadrilateral+"
(four wasmos-native satisfiers on one Runtime).

`cognition-openvino-wasmos-satisfier` + `warm-classify-openvino-actor`
land the OpenVINO lane.  Reuses `cognition_openvino_adapter::real::ffi`
(the raw OV C API bindings) — no cognition-runtime types cross
the boundary, same discipline as `cognition-openvino-adapter-host`'s
wasmtime path.  The C-side pointer wrappers (CorePtr, ModelPtr,
CompiledPtr, InferRequestPtr, TensorPtr, ShapePtr, OutputConstPortPtr)
are vendored one-time from the adapter-host with matching Drop
impls, so nothing leaks on partial-load failures.

OpenVINO's WIT surface is the simplest of the four:
`session::load(bytes, device: string)`, `input-names()`,
`output-names()`, `run(inputs) -> outputs`.  `device` hardcoded to
`"CPU"` in the actor for the pilot; per-key device dispatch is a
follow-up.  ONNX reads native (`ov_core_read_model_from_memory_buffer`
accepts ONNX bytes), so the same `mobilenetv2.onnx` fixture the
ORT lane uses works verbatim — no format conversion.

Bench (20 iters c=1, bus.jpg, mobilenetv2.onnx):

    warm       : 1388 ms
    per-call   :  mean 28.1 ms  min 25.9  p95 31.6
    throughput : 35.5 req/s
    top-1      : label 734 (matches ORT — same ONNX input)

**Narrowly the fastest engine** on this workload — edges ExecuTorch
by 0.5 ms mean and takes the lowest min of any engine (25.85 ms).
For ONNX-native workloads on Apple Silicon, OpenVINO is now the
top pick.

### 8.7 Quadruple cross-engine (all four, one Runtime)

Bench grew `--wasm4`/`--model4`/`--image4` so a fourth
lane spawns from its own actor wasm.  Quad pass rotates
slot % 4 through {ORT, LiteRT, ExecuTorch, OpenVINO}.

20-wave × c=4 clean run, same bus.jpg, mobilenet across all
four engines (native format per engine; OpenVINO reads the
ORT lane's .onnx directly):

| pass | mean | min | p95 | throughput | % of ideal sum |
|---|---:|---:|---:|---:|---:|
| Sum of solos (ORT+LiteRT+ET+OV) | — | — | — | 115 req/s | 100 % (ceiling) |
| Cross c=2 (ORT+LiteRT) | 37 ms | 31 | 45 | 48.7 | **91 %** |
| Cross c=3 (+ExecuTorch) | 43 ms | 34 | 52 | 61.3 | **77 %** |
| **Cross c=4 (+OpenVINO)** | **50 ms** | **33** | **78** | **56.6** | **49 %** |

**Follow-up (2026-09-03, same session):** the earlier "quad
is worse than triple" reading was **underload masquerading as
saturation**.  At c=4 with 4 lanes, each lane sees only one
request per wave — the engine's thread pool sits idle between
requests, and per-call latency stays high.  Bumping the same
quad configuration to c=8 (2 requests per lane per wave) fills
the pipelines:

| pass | throughput | % of ideal 115 sum |
|---|---:|---:|
| Cross c=3 (3 lanes @ 1 req each) | 61.3 req/s | 53 % |
| Cross c=4 (4 lanes @ 1 req each) | 56.6 req/s | 49 % |
| **Cross c=8 (4 lanes @ 2 req each)** | **86.5 req/s** | **75 %** |

Deployment recipe REVISED: pool size should track CPU headroom
AND concurrency-per-lane should stay ≥ 2 to keep each engine's
thread pool primed.  Under those conditions, quad IS worth
the fourth engine — the marginal contribution is real, just
invisible under a c=1-per-lane workload.

Top-1 sanity all four: bus.jpg → ORT 734, LiteRT 655,
ExecuTorch 654, OpenVINO 734.  Each engine sees only its own
model file; OpenVINO shares ORT's ONNX so their top-1
matches.

### 8.8 Still queued

- Fix the ExecuTorch XNNPACK link path (blocker for
  runtime); write a portable-ops fixture or teach
  executorch-sys the backend feature story.
- Full LiteRT / ExecuTorch WIT (signature/method-names
  discovery + multi-signature dispatch + more delegates);
  grow when a real caller needs it.
- classify-batch replacement per
  [[xnnpack_per_invoke_overhead]] — the actor pool
  already amortises across requests through mailbox
  serialisation, so a batch WIT verb may not add value.

## 9. Risks + open questions

1. **Image decode boundary.** Driver-side vs actor-side.
   Driver-side is simpler; actor-side needs image-crate
   wasm build. Pilot picks driver-side.
2. **Second fixture for cross-graph parallelism proof.**
   The current smoke test uses one .onnx model. Phase 1
   can validate on one graph if a second isn't handy;
   cross-graph is a stretch goal.
3. **`cognition-ort-wasmos-satisfier` session table
   shared across actors.** Confirmed by design (satisfier
   was built with `Arc<Mutex<HashMap<u32, Session>>>`);
   two actors under one runtime naturally share the
   backend. Bench should confirm no accidental cross-
   actor state leakage.

## 10. What lands where

- `docs/spec/wasi-nn-warmup-pool.md` — this doc.
- `wit-packages/tegmentum-classify-actor/wit/warm-classify.wit`
  — new.
- `crates/warm-classify-actor/` — new, standalone
  (cargo-component wasm32-wasip2).
- `crates/wasi-nn-actor-driver/` — new (native, tokio + Girder).
- Nothing in `wasi-nn-image-classify-smoke`,
  `wasi-nn-native-host`, or the four lane satisfiers
  changes.
