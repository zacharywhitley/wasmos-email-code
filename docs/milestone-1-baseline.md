# Milestone 1 — Baseline

Scope: docs/architecture.md Part I §18 Milestone 1, the "Establish
functional and performance baselines" sub-item.

Numbers are the point. Everything else Milestone 1 asks for is in
[`milestone-1-inventory.md`](milestone-1-inventory.md).

## Test rig

| | |
| --- | --- |
| Machine | MacBook Pro, Apple M2 Max, 12 cores (8P + 4E), 32 GB |
| OS | macOS 15.5 (24F74) |
| Node | v26.4.0, darwin arm64 |
| Python | 3.13.0 |
| Torch | 2.13.0 (CPU wheel) |
| `onnxruntime-node` | 1.27.0 |
| `piper-phonemize` | 1.4.7 |
| `n2words` | 5.1.2 |
| Repo | `geronimi73/inflect-tts@aa51b78` |

## What was actually run

The CLI in `inference-nodejs/`, not the browser. Same encoder + decoder
ONNX graphs, same JS-side RNG and `z_p` math, same postprocessing
(inventory §11 confirms the browser is a port of this). Native ORT with
its WebGPU execution provider is what `onnxruntime-web/webgpu` also wraps.

Not covered here — punted to a follow-up if we want browser numbers:
`phonemizer` npm package (browser's espeak-ng replacement for
`piper-phonemize`), OPFS caching, worker `postMessage` overhead, WAV
encoding in main thread, iOS/Safari-specific paths, model download over
network.

**Input:** `"A small voice can still have something meaningful to say."`,
seed 7, speed 1.0, variation 0.667. Fits in one chunk (< 280 chars), so
one encoder + one decoder invocation per synthesis. All numbers are `run.js`'s
own `Inference took ...s` timing — includes phonemization, tensor
construction, both `session.run()` calls, waveform assembly, WAV encoding.
Excludes model load (a separate CLI startup phase).

Three runs per configuration; first run pays the ORT session warm-up cost
inside the measured window.

## Results

| Model | Backend | Run 1 | Run 2 | Run 3 | Avg | Steady state |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| nano | CPU | 0.13s | 0.13s | 0.13s | 0.130s | 0.130s |
| nano | WebGPU | 1.40s | 0.12s | 0.11s | 0.543s | 0.115s |
| micro | CPU | 0.25s | 0.25s | 0.25s | 0.250s | 0.250s |
| micro | WebGPU | 0.21s | 0.13s | 0.14s | 0.160s | 0.135s |

Reference from the upstream README on the author's machine, for context:

| Model | Backend | README |
| --- | --- | ---: |
| nano | CPU | 0.15s |
| nano | WebGPU | 0.12s |
| micro | CPU | 0.29s |
| micro | WebGPU | 0.18s |

Same order of magnitude, both machines. CPU on M2 Max lands ~13% faster
than the author's; steady-state WebGPU is comparable.

## Observations that matter for later milestones

**CPU is fully deterministic and has no warm-up.** All three runs land on
the same timing to two decimal places, and the WAV output is byte-identical
across runs (md5 confirmed). `session.run()` steady-state is what the CLI
reports on the first call.

**WebGPU has a real warm-up cost.** Run 1 for nano is 1.4s — an order of
magnitude over the steady-state 0.12s. Milestone 9's TVM/AOT provider
should either eliminate this (ahead-of-time compilation is exactly the
right answer per Part II §11) or expose it explicitly through the
inference-provider WIT (a "warm the pipeline" call, or model-load-time
compilation). For a UI where the user hits Generate once, this is the
number that governs perceived latency.

**WebGPU is faster than CPU in steady state**, but not by a lot at this
model size: nano's steady-state WebGPU/CPU ratio is 0.115/0.130 ≈ 0.88 —
saves ~15ms on a ~130ms operation. Micro's ratio is 0.135/0.250 ≈ 0.54 —
saves ~115ms on a ~250ms operation. The larger the model, the more WebGPU
pays off. Both consistent with the README's numbers.

**Bit-exact reproducibility does not hold across backends.** Same seed,
same input, same everything at the JS pipeline level:

```
nano  CPU     c997b90578b41eb7b7e4257ca5d0f056
nano  WebGPU  878933ead8ac04185b59e9576eaf7633
micro CPU     dfbd75c8fa2bb35d0caa72af9c4cb3fa
micro WebGPU  299eb80e384966825f9aaf021060d6bf
```

CPU and WebGPU produce different bit-exact WAV outputs, but both are
deterministic within a backend (all three MD5s per row identical). This is
kernel-level floating-point op ordering, not a bug — the same VITS graph
executed by different backends legitimately produces slightly different
samples. **Consequence:** the `tegmentum:ai/speech.synthesize()` contract
in Seam A cannot promise bit-exact reproducibility across
inference-provider swaps. It can promise perceptual equivalence and
per-provider determinism. This directly affects Milestone 9's acceptance
test (Part I §11) — the "semantic behavior: unchanged" line has to be
interpreted at the audio-equivalence level, not the byte level.

**Output sizes are stable per model.** 155,692 bytes for nano, 153,644 for
micro (both include the 44-byte WAV header). That works out to ~3.5s of
mono 22050 Hz audio for the test sentence — sensible for the text length,
and identical across runs of the same (model, backend). Confirms the
`RandomNormalLike` seed control is doing its job: same seed → same
duration predictor output → same frame count → same sample count.

## Anchors for later comparisons

When the inference-provider layer is later replaced (Milestone 9), these
are the numbers the new provider needs to hold up against on this rig:

```
nano   steady:  CPU 0.13s  |  WebGPU 0.12s
micro  steady:  CPU 0.25s  |  WebGPU 0.14s
warm-up: WebGPU nano +1.3s, WebGPU micro +0.07s
```

Not tracked here but worth capturing if a real regression appears: memory
footprint, session-creation time, phonemization time in isolation, WAV
encoding overhead, worker `postMessage` overhead.

## Reproducing

Prerequisites (once):

```
# clone the upstream at aa51b78 as a sibling to cognition/
git clone https://github.com/geronimi73/inflect-tts.git

# Python side: torch (CPU wheel) + hf_hub + onnx
cd inflect-tts
python3 -m venv .venv
.venv/bin/pip install torch --index-url https://download.pytorch.org/whl/cpu
.venv/bin/pip install numpy huggingface_hub onnx

# Node side
cd inference-nodejs && npm ci && cd -

# Export both models to ONNX
.venv/bin/python inference-nodejs/scripts/export_onnx.py --model nano  --out-dir inference-nodejs/models/nano
.venv/bin/python inference-nodejs/scripts/export_onnx.py --model micro --out-dir inference-nodejs/models/micro
```

Benchmark loop (used verbatim for the numbers above, three runs each):

```
cd inflect-tts/inference-nodejs
for backend in cpu webgpu; do
    for model in nano micro; do
        flag=""
        [ "$backend" = "webgpu" ] && flag="--webgpu"
        for i in 1 2 3; do
            node run.js --model "$model" \
                --text "A small voice can still have something meaningful to say." \
                --seed 7 --output "/tmp/${model}-${backend}-${i}.wav" $flag \
                | grep 'Inference took'
        done
    done
done
```

The scratchpad copy (`bench.sh`) also prints per-config averages and lives
at `/tmp/claude-501/.../scratchpad/bench.sh`.
