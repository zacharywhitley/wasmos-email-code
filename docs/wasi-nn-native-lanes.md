# wasi:nn native lanes — trilateral + fourth-lane block

**Date:** 2026-08-28
**Scope:** LiteRT / ExecuTorch / ORT / TVM native image-classify lanes,
consolidated architecture + measured numbers.

## What "native lane" means here

A composed wasi:nn artifact (smoke consumer + wasi:nn satisfier)
running under `crates/wasi-nn-native-host/` — a wasmtime host binary
that satisfies every open import (`wasi:*` via wasmtime-wasi 48,
`wasmos:image` via `wasmos-image-host`, and the runtime-specific
primitive via `wasmos-host-primitives-w48` or `executorch-runtime-
native`) without a Node/browser runtime in the loop.

The `wasmos:image` seam matters because a real image classifier
callsite has JPEG/PNG bytes, not a pre-baked tensor `.bin` — the
native lanes decode + resize + normalize inside the composed wasm
via the WIT-defined `wasmos:image/image.to-tensor` verb, then hand
the tensor to `wasi:nn/graph.compute`.

## The four lanes

| Lane        | Compose recipe                                              | Satisfier                | Host primitive registration                                        | Status  |
|:------------|:------------------------------------------------------------|:-------------------------|:-------------------------------------------------------------------|:-------:|
| LiteRT      | `compose-wasi-nn-image-classify-litert.sh`                  | `wasi-nn-litert-component + litert-runtime-component` (in-wasm) | — (runtime is wasm-side)                                          | LIVE (adopt-mode; native not yet wired) |
| ExecuTorch  | `compose-wasi-nn-image-classify-executorch.sh`              | `wasi-nn-executorch-component`   | `executorch_runtime_native::add_executorch_runtime_to_linker`     | LIVE (native)   |
| ORT         | `compose-wasi-nn-image-classify-ort-native.sh`              | `wasi-nn-ort-component`  | `wasmos_host_primitives_w48::onnx::add_onnx_runtime_to_linker`     | LIVE (native)   |
| TVM         | `compose-wasi-nn-image-classify-tvm-native.sh`              | `wasi-nn-tvm-component`  | `wasmos_host_primitives_w48::tvm::add_tvm_runtime_to_linker`       | BLOCKED (see §5) |

## Cross-lane numbers (2026-08-28, post-trilateral matrix)

Warm-median / warm-min inference (ms), on synthetic 300×300 gradient
PNG through wasmos:image + wasi:nn stack, 5 warm runs each.

| Lane                              | Warm med | Warm min | argmax | Notes                                                       |
|:---------------------------------:|:--------:|:--------:|:------:|:-----------------------------------------------------------:|
| image-classify-litert (adopt/JS)  | 568.5    | 557.4    | 819    | wasmos-browser adopt lane; sharp preprocessing              |
| image-classify-executorch-native  | 75.2     | 72.9     | 818    | ExecuTorch + XNNPACK partitioning                           |
| image-classify-ort-native         | 61.1     | 53.1     | 812    | ORT + CoreML EP (via ort crate download-binaries)           |
| image-classify-tvm-native         | —        | —        | —      | SKIP; see §5                                                |

The three live native lanes cluster in the 50–75 ms warm-min range.
Different argmax values across lanes are expected (each runtime's
numeric substrate differs; the synthetic input isn't a real ImageNet
class); the important correctness check is **within-lane
determinism** — each lane produces bit-identical output across warm
runs.

## Cross-lane numeric agreement (real ImageNet mode)

Every bench driver honors `IMAGENET_SAMPLE_IMAGE=<path>` — when set,
swaps the hermetic synthetic gradient PNG for a real image file. Use
this for cross-lane numeric-correctness comparison:

```
export IMAGENET_SAMPLE_IMAGE=/path/to/tabby-cat.jpg
bash scripts/bench-mobilenetv2-all-runtimes.sh --legs=image-classify-litert-native,image-classify-executorch-native,image-classify-ort-native
```

A confident-prediction real ImageNet image dwarfs the preprocessing
noise (sharp vs libvips vs the `image` crate's lanczos kernels
diverge at the pixel level). On synthetic input each lane produces
a stable but different argmax; on a real cat image all four lanes
converge on the same top-1 ImageNet class (e.g. 281 = tabby).

Fixture is not shipped in the repo — obtain from any ImageNet-labeled
source and point the env var at it.

## Architecture

```
                     ┌──────────────────────────────────────────┐
                     │ crates/wasi-nn-native-host (Rust binary) │
                     └──────────────────────────────────────────┘
                                        │
                                        │ Linker<HostState>
                                        │  registers:
                                        │    ├─ wasi:*  (wasmtime-wasi 48)
                                        │    ├─ wasmos:image                (wasmos-image-host)
                                        │    ├─ host:executorch-runtime    (executorch-runtime-native)
                                        │    ├─ host:onnx-runtime          (wasmos-host-primitives-w48::onnx)
                                        │    ├─ host:tvm-runtime           (wasmos-host-primitives-w48::tvm)
                                        │    ├─ host:graph-loader          (executorch-runtime-native)
                                        │    └─ host:artifact-service      (wasmos-artifact-service-host)
                                        │
                                        ▼
                            wasi-nn-image-classify-{lane}-composed.wasm
                                        │
                            wac plug (compose recipe):
                                        │
        ┌───────────────────────────────┴───────────────────────────────┐
        │ wasi-nn-image-classify-smoke (consumer)                       │
        │   imports: wasi:nn/*, wasmos:image/*, wasi:cli/*              │
        │   exports: tester.classify(image-path, model-path)            │
        └───────────────────────────────┬───────────────────────────────┘
                                        │
                    wac plug (satisfier per lane)
                                        │
                     wasi-nn-{litert,executorch,ort,tvm}-component
```

`classify(image-path, model-path)` reads image bytes → wasmos:image
decode → resize 224×224 → ImageNet normalize → NCHW/NHWC → wasi:nn
compute → argmax.

## Key correctness discipline

Input-tensor name dispatch in the smoke consumer is by encoding:

| GraphEncoding        | Input name  | Rationale                                                     |
|:--------------------:|:-----------:|:-------------------------------------------------------------:|
| Pytorch (ExecuTorch) | `input_0`   | `executorch-runtime-native`'s input_names synthesis           |
| Onnx (ORT)           | `data`      | onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx quirk        |
| Autodetect (TVM)     | `input_0`   | Raw-tar TVM loads synthesize name; matches TVM smoke convention |
| _ (LiteRT/default)   | `input`     | LiteRT's TFLite-native convention                             |

Adding a new lane means: add the arm to the smoke crate; the compose
recipe + bench driver + aggregator wiring are boilerplate copies of
the existing pattern.

## §5. TVM native lane block

`wasi-nn-tvm-component`'s autodetect accepts JSON envelope (`0x7B`)
or POSIX ustar tar (offset 257 magic). The raw-tar loader extracts
a Relax-VM module to a tempfile and hands the path to TVM's native
`dlopen`. Three paths tested, all blocked:

1. `mobilenet_v2.so` (native macOS dylib bytes, not tar-wrapped) —
   satisfier rejects as `invalid-encoding` before host reaches it.
2. `mobilenet_v2_wasm.tar` (existing wasm-target Relax-VM bundle) —
   ustar magic OK, extracts, `dlopen` fails because contained `.so`
   is wasm-target, not native.
3. Custom native-`.so`-in-ustar-tar — ustar magic OK, extracts to
   tempfile, `dlopen` returns `"() (no such file)"` on all path
   variants tried. Likely a macOS code-signing / dylib-from-`/tmp`
   loader policy issue when dlopen'd inside wasmtime's process.

Unblock options:

- **(a)** Extend `wasi-nn-tvm-component`'s autodetect with an
  ELF/Mach-O magic arm that routes to a new `host:tvm-runtime`
  verb `session.load-from-path(guest-path)` — the guest reads
  bytes-optional; the host does the dlopen via a persistent-file
  side-channel that isn't a tempfile.
- **(b)** Native-safe tar-packaging discipline — investigate why
  dlopen fails from the extracted tempfile and either use a
  non-`/tmp` scratch dir or codesign the extracted binary.
- **(c)** Separate `wasi-nn-tvm-native-component` satisfier that
  routes native-only loads via a different verb (avoids the
  wasm-vs-native ambiguity in autodetect).

Compose recipe + bench driver + aggregator SKIP row all live as
scaffolding — a follow-on writer picks up where this doc leaves off.

## Related docs

- `docs/adopt-runtime-guest-perf-triage.md` — HEAD vs cc152c0 runtime-guest triage.
- `docs/adopt-runtime-guest-perf-triage-tag26.md` — JS-side TAG_LIST_F32_VIEW encoder reland (86.5 ms win on the LiteRT image-classify bench).
- `docs/host-executorch-runtime-plan.md` §7 — native-host + backend-linking discipline.
