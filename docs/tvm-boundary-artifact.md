# TVM Shape-Agnostic Decoder Boundary Artifact

Characterizes the deviations from M9 §"Shape-agnosticism" and
M9.7 §4 that forced the M4/M5 tolerance from 4 to 64 (nano) /
200 (micro). Reproducer:
[`scripts/analyze_boundary.py`](../crates/inflect-tvm-kernel/scripts/analyze_boundary.py).

## 1. Not a TVM bug

Feed ORT's decoder its natural-shape `z_p`, then feed it the same
tensor zero-padded to `frame_count=1024` (waveform truncated back
to `actual_frames * hop`). The tail spike matches TVM's byte-for-byte:

| Comparison | max abs f32 | last-bin i16 max | diffs > 4 |
| --- | --- | --- | --- |
| ORT padded vs ORT natural | 0.0096 | 312 | 1678 |
| TVM padded vs ORT natural | 0.0096 | 312 | 1678 |
| TVM padded vs ORT padded  | 6.9e-7 | 0 | 0 |

TVM and ORT are byte-equivalent on the same padded input. The
deviation is inherent to any conv decoder over zero-padded `z_p`;
the bridge pads because the bundle has one fixed `frame_count`.

Test: micro at `actual_frames=300`, `frame_count=1024`,
`inter_channels=192`; z_p from `default_rng(7)`.

## 2. Where deviations sit

All large i16 diffs cluster in the last decile. Bins 0-8 (samples
0-69120) show max abs = 1 — the ORT-vs-ORT numeric floor. Bin 9
(samples 69120-76800, the last 320 ms) carries every `|Δ| > 4` and
every `|Δ| > 30`. Reproduces M9.7's bin table with a controlled
decoder-only run: the stack's backward receptive field reaches
~30 z_p frames from the last output position, so the last 30 * hop
= 7680 samples pick up the padded region.

## 3. Which ConvTranspose contributes

Diffing padded vs natural at each ConvTranspose output (ONNX
rewritten to expose `/dec/ups.N/ConvTranspose_output_0`) shows
contamination enters at the first stage and propagates:

| Stage | k, s | out frames | head max abs | tail max abs |
| --- | --- | --- | --- | --- |
| ups.0 | 16, 8 | 2,400 | 3e-6 | 2.98 |
| ups.1 | 16, 8 | 19,200 | 1e-6 | 0.35 |
| ups.2 | 4, 2 | 38,400 | 8e-6 | 0.12 |
| ups.3 | 4, 2 | 76,800 | 7e-7 | 0.034 |

`head_max_abs` (first 90%) is at the float32 noise floor across
all four — padded and natural identical. `tail_max_abs` (last 10%)
appears at ups.0 already; downstream stages smear it. Since ups.0
convolves directly over raw z_p, no upstream mitigation is
possible. The `k=16, s=8` stages provide most of the reach,
compounded by MRF resblocks (dilations 1/3/5, kernels 3/7/11).

## 4. Mitigation options

**A. Mirror-pad `z_p` (implemented, no measured effect).** Reflect
the last N frames into the padded tail before the FFI call (both
`pad_to_expected` implementations). A mirrored boundary is closer
to "signal continues" than a hard zero step. Landed in all three
sites (`crates/inflect-tvm-kernel/src/tvm.rs`,
`crates/inflect-tvm-kernel/scripts/tvm_infer.py`,
`crates/inference-provider-tvm/src/lib.rs`) — no recompile, no
bundle inflation. `y_mask` stays zeroed so the mask multiply is
unchanged.

Empirically the mitigation does **not** reduce the artifact on this
decoder: micro at the M5 sentence still shows max abs 120, RMS
3.239 (byte-identical MD5 before/after), and an ORT probe of
`/flow/flows.6/pre/Conv_output_0` shows the actual-region output
is bit-identical between zero-pad and reflect-pad z_p. Root cause:
the first spatially-nontrivial Conv over z_p (`/flow/flows.6/pre/Conv`)
has kernel_shape = [1], and the immediately-following
`Mul(*, y_mask)` zeros the padded tail before any spatially-mixing
op (`enc/in_layers.*` kernel=5 or `/dec/conv_pre/Conv` kernel=7)
touches it. The mirrored values never reach the ConvTranspose stack.

The reflect fill is retained anyway — it's the cheaper of the two
sides of §4B, and stays correct if a future decoder rewrite drops
the pre-`enc` mask multiply — but Option B (bucketed decoders) is
now the only mitigation with a data-backed expectation of shrinking
the artifact.

**B. Bucketed decoders + shortest-fit dispatch.** Compile 3-4
decoders at increasing `frame_count` (e.g. 128, 384, 768, 1024).
The bridge picks the smallest whose compiled shape >=
`actual_frames`. The artifact scales with `frame_count -
actual_frames`, so a tighter fit collapses it proportionally.
Costs one `.so` per bucket (13 MB nano, 31 MB micro) plus a
select branch; compile pipeline unchanged. Same lever
M9 §5 followup 5's sentence-exact dims used at the extreme.

Original plan recommended **A first** (single-day, no bundle
inflation), **B in reserve**. A landed but nulled out on this
decoder architecture per §4A above; if the artifact must actually
shrink, **B is now the only path**. Truncating more output samples
was rejected: the artifact reaches as far as the receptive field
does; truncating further just drops real audio at the tail.
