# wasmos-image-host image-crate vs libvips backend parity

**Date:** 2026-08-28
**Bench:** `target/release/wasi-nn-native-host` (built twice: default
+ `--features libvips`) driving the wasi-nn-image-classify-executorch
composed artifact.
**Method:** 6 real ImageNet fixtures from
`~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/fixtures/images/`.
Single-shot classify per image per backend.

## Results

| Image           | image-crate argmax | libvips argmax | image-crate argmax_value | libvips argmax_value | Δ value |
|:---------------:|:------------------:|:--------------:|:------------------------:|:--------------------:|:-------:|
| banana.jpg      | 954                | 954            | 7.7428                   | 7.7397               | -0.040% |
| bus.jpg         | 654                | 654            | 6.5442                   | 6.5985               | +0.83%  |
| coffee_mug.jpg  | 504                | 504            | 5.7443                   | 5.7216               | -0.39%  |
| pug.jpg         | 254                | 254            | 4.9203                   | 4.9372               | +0.34%  |
| samoyed.jpg     | 258                | 258            | 5.2096                   | 5.2396               | +0.58%  |
| soccer_ball.jpg | 805                | 805            | 7.4758                   | 7.4442               | -0.42%  |
| **argmax match**| **6/6**            | **6/6**        |                          |                      |         |

## Interpretation

- **Argmax fully agrees.** Both backends produce the same top-1
  class on every real ImageNet fixture. The pipeline downstream of
  `wasmos:image` (wasi:nn compute → argmax) is robust to
  sub-percent logit differences.
- **argmax_value differs by 0.04-0.83%.** The image-crate's
  `image::imageops::resize` uses a Lanczos3 filter with its own
  pixel-weighting scheme; libvips's `resize_with_opts(Kernel::Lanczos3)`
  uses libvips's Lanczos3 implementation. These implementations differ
  in their sampling grid + windowing math, so a resize of the same
  pixels produces slightly different output pixels, which propagate
  to slightly different logits, which give slightly different top-1
  softmax values.
- **Neither backend is "right" or "wrong."** ImageNet MobileNetV2 is
  confident enough on these images that a <1% logit shift can't flip
  the argmax. For strict byte-parity with the sharp/JS adopt lane
  (which uses libvips underneath), use `--features libvips`; for a
  no-system-dep build, use the default image-crate backend.

## Timing note

Not measured here — see `docs/wasi-nn-real-image-validation.md` for
per-lane inference times. The libvips backend's first invocation
in a process pays ~150 ms of `VipsApp` initialization; subsequent
calls in the same process are on par with image-crate. In the
bench harness (subprocess per iter) libvips pays that init cost
every iteration; a real embedder holding a persistent process
amortizes it away.

## Reproducer

```
cd ~/git/cognition
export EXECUTORCH_RS_EXECUTORCH_LIB_DIR=...

# Build both binaries
cargo build --release -p wasi-nn-native-host                 # → default (image-crate)
cargo build --release -p wasi-nn-native-host --features libvips  # → libvips (last-wins on-disk)

# Sweep via the pre-built binary directly (bypass bench scripts'
# rebuild step, which would swap features back to default)
IMGS=~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/fixtures/images
target/release/wasi-nn-native-host \
    --component target/wasm32-wasip1/release/wasi-nn-image-classify-executorch-composed.wasm \
    --dir "$IMGS:/img" --dir "$HOME/git/cognition-models/mobilenet-v2-executorch:/models" \
    --image /img/pug.jpg --model "/models/mobilenet_v2.pte?encoding=pte" --runs 1
```

## Verdict for the trilateral+

The `wasmos:image` seam is **substrate-agnostic on the correctness
axis** — either backend produces classified real images correctly.
The libvips backend is worth enabling if a caller needs bit-parity
with the sharp/JS adopt lane's preprocessing output; otherwise the
default image-crate backend keeps the binary small + system-dep-free.
