# Milestone 9.7 — Completion (micro model)

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: resolves M9 §9.7 (deferred in M9's original plan, reopened in
[`milestone-9-completion.md`](milestone-9-completion.md) §5 followup 5).
Micro was deferred at M9 with the note "likely same encoder block".
Now that `patch_encoder.py` and the shape-agnostic bridge landed
(M9 completion 2026-07-28 updates), the encoder story generalizes.

The micro pipeline works end-to-end through every provider path M9
exercised for nano — including TVM, which the encoder patch cleanly
unblocks. This is a **complete** sub-milestone: micro is now a
first-class model alongside nano.

Reads on top of
[`milestone-9-completion.md`](milestone-9-completion.md) (whose
correctness numerics this doc mirrors),
[`milestone-1-baseline.md`](milestone-1-baseline.md) (whose Node CLI
baseline procedure this doc reuses), and
[`milestone-5-completion.md`](milestone-5-completion.md) (whose
`wit/inference.wit` micro flows through untouched).

---

## 1. Status

All four verification paths from M9's playbook pass on micro at the
standard `nano-cpu-seed7` inputs (M5 sentence, seed=7, CPU-only). Zero
new upstream TVM bugs fired — the encoder patch mechanism resolved
every runtime-Range in micro's encoder identically to nano's (three
Range nodes each, same shape).

| Path | MD5 | Match |
| --- | --- | --- |
| Node CLI (onnxruntime-node 1.27) | `dfbd75c8fa2bb35d0caa72af9c4cb3fa` | baseline (reference) |
| M5 host (wasmtime + ort 2.0-rc.10) | `1c225e0e3c4cdd3566f57faf326ed367` | tolerance-band vs Node (1.5% diffs, max abs 4, RMS 0.132) |
| Wasmos partial (`--features provider-ort`, native `tegmentum:ai/inference`) | `1c225e0e3c4cdd3566f57faf326ed367` | bit-exact vs M5 host |
| Wasmos composed (`--features provider-ort`, `host:onnx-runtime`) | `1c225e0e3c4cdd3566f57faf326ed367` | bit-exact vs M5 host |
| Wasmos partial (`--no-default-features --features provider-tvm`) | `e0f8f11a771407aa3e61126d299c46a3` | tolerance-band vs ORT paths (4.8% diffs, max abs 120, RMS 3.24) |

The Rust/ORT paths lock a new **micro/CPU/seed7 wasmtime-path
baseline** (`1c225e0e3c4cdd3566f57faf326ed367`), which mirrors nano's
`65c75c8498be18675f140118953cb406`. The Rust-vs-Node divergence for
micro has the same signature as nano's (docs/milestone-1-baseline.md):
onnxruntime version drift, bounded at |Δ| ≤ 4 on int16.

---

## 2. Model characteristics

Micro is a same-architecture, larger-capacity sibling of nano:

| Config | Nano | Micro |
| --- | --- | --- |
| `model.inter_channels` | 128 | **192** |
| `model.filter_channels` | 384 | **768** |
| `model.n_layers_q` | 2 | 3 |
| `model.upsample_initial_channel` | 192 | **320** |
| `data.sampling_rate` | 24,000 Hz | 24,000 Hz (same) |
| `data.hop_length` | 256 | 256 (same) |
| Encoder ONNX size | 3.5 MB | 5.5 MB |
| Decoder ONNX size | 12 MB | 29 MB |
| Encoder `.so` size | 4.6 MB | 8.2 MB |
| Decoder `.so` size | 13 MB | 31 MB |
| Same-sentence sample count (M5 text, seed=7) | 77,824 | 76,800 |

Sample rate and hop_length match nano; the `hop = waveform.shape[-1] /
y_mask.shape[-1]` reconciliation in the bridge (M9 §"Shape-agnosticism")
holds without modification. Both metrics evaluate to `256` on both
models.

---

## 3. TVM bundle production

### The nano-tvm bundle wrapper

Nano's `tvm_compile.py` hardcodes the decoder's `z_p` input pinning at
`[1, 128, frame_count]` — correct for nano's `inter_channels=128`,
wrong for micro's `192`. Two parallel agents are actively editing
`tvm_compile.py` (autotuning follow-up + native-FFI wiring per M9 §5
followups #2 and #4) so parameterizing the constant there is a merge-
conflict risk right now.

The solution is a companion script, `tvm_compile_bundle.py`, that
reads `inter_channels` from the model's `config.json` and reuses
`tvm_compile.compile_one` and `patch_encoder.patch` unchanged.
Everything else (Range-limit rewrite, onnxsim pinning, from_onnx,
tvm.compile, export_library, `graph-io.json` emission) is byte-for-
byte identical to nano's path.

### Command

```
python crates/inflect-tvm-kernel/scripts/tvm_compile_bundle.py \
    "$INFLECT_TTS_ROOT/inference-nodejs/models/micro" \
    "$INFLECT_TTS_ROOT/inference-nodejs/models/micro-tvm" \
    --token-count 256 --frame-count 1024
```

Same defaults as nano's shape-agnostic bundle (M9 §"Shape-agnosticism"
2026-07-28 update): `token_count=256`, `frame_count=1024`. One bundle
handles arbitrary utterances up to those bounds.

Produces `micro-tvm/{encoder.so, decoder.so, config.json,
compile-info.json, graph-io.json, encoder.patched.onnx}`. The `.so`
files (~40 MB total) are **not committed** — same convention as nano's
sidecar (M9 §5 followup 6).

### Compile stats (host llvm target, TVM 0.25.0.post1)

| Graph | Nodes (source → simplified) | Frontend | Compile | Export | Output |
| --- | --- | --- | --- | --- | --- |
| encoder (post-patch) | 1,416 → 202 | 0.03 s | 0.64 s | ~0.5 s | 8,164,008 B |
| decoder | 979 → 410 | 0.09 s | 1.00 s | ~0.5 s | 31,013,208 B |

Both graphs compile cleanly — no new upstream TVM bugs on micro. The
three Range nodes in micro's encoder classify the same as nano's: one
token-axis (`/enc_p/Range` → limit becomes `Constant(256)`), two
frame-axis (`/Range`, `/Range_1` → `Constant(1024)`). The
`patch_encoder.py` DFS-back-to-inputs heuristic is model-agnostic.

---

## 4. Numerics

### ORT paths (bit-exact)

All three ORT paths (M5 host, wasmos partial, wasmos composed) produce
identical bytes on the M5 sentence at seed=7:
`1c225e0e3c4cdd3566f57faf326ed367`. The `host:onnx-runtime` extra WIT
hop introduces no drift — same result as nano.

### Node CLI vs Rust/ORT

Micro:

    76,800 samples, 1,120 diffs (1.46%), max abs 4, RMS 0.132

Fits nano's tolerance-band envelope (docs/milestone-1-baseline.md):
max abs ≤ 4, ratio ≤ 5%, RMS ≤ 1.0. Same signature — onnxruntime
version drift, last-bit rounding.

### TVM vs ORT (shape-agnostic bundle)

Micro at `(token_count=256, frame_count=1024)`:

    76,800 samples, 3,701 diffs (4.82%), max abs 120, RMS 3.239

Wider than nano's `(21, 0.784)` on the same sentence. Investigation:
all large diffs concentrate in the final 10% of the waveform — the
tail 8-16k samples where the decoder's `ConvTranspose` convolves over
zero-padded `z_p` past `actual_frames`. Bin-by-bin:

| Waveform bin (10ths) | Total diffs | Diffs where |Δ| > 30 |
| --- | --- | --- |
| 0 | 7 | 0 |
| 1 | 239 | 0 |
| 2 | 663 | 0 |
| 3 | 22 | 0 |
| 4 | 93 | 0 |
| 5 | 94 | 0 |
| 6 | 134 | 0 |
| 7 | 295 | 0 |
| 8 | 149 | 0 |
| **9** | **2,005** | **199** |

The interior 90% of the audio has max abs < 30 (0.09% amplitude). All
199 diffs where |Δ| > 30 sit in the last bin. This is the same shape-
agnostic-boundary artifact M9 documented on nano, scaled by micro's
larger decoder receptive field (`upsample_initial_channel=320` vs
`192`, more filters convolving through the padded/actual boundary).
Perceptually inaudible: 120 / 32,768 ≈ 0.37% amplitude at peak, well
below anything an ear resolves.

Sentence-exact compile dims (e.g. `token_count=128`, `frame_count=304`
for this exact input) would collapse the tail bump back to the strict
nano-equivalent envelope — same trade-off M9 documented.

---

## 5. Test suite additions

Two new integration tests in
`crates/inflect-component-wasmos-host/tests/`:

- **`e2e_micro.rs`** — provider-ort. Mirrors `e2e.rs` (nano) but points
  at `models/micro/`. Asserts bit-exact match against the micro
  wasmtime-path baseline `1c225e0e3c4cdd3566f57faf326ed367` on both
  partial and composed paths. Same skip-gracefully-if-missing shape as
  nano.

- **`e2e_micro_tvm.rs`** — provider-tvm. Mirrors `e2e_tvm.rs` (nano)
  but points at `models/micro-tvm/`. Loads a pre-produced ORT
  reference WAV (`$INFLECT_TTS_ROOT/inference-nodejs/samples/micro-cpu-
  seed7.wav`) and applies a widened tolerance band: `max_abs ≤ 200`,
  ratio ≤ 10%, RMS ≤ 4.0. The wider envelope accommodates the boundary
  artifact scaling documented in §4 — micro's larger decoder needs
  more slack than nano's `max_abs ≤ 64`.

Test names deliberately match the nano tests' naming pattern so
`cargo test -p inflect-component-wasmos-host` runs both models where
both bundles are present. Regression control: the M9 nano tests still
pass unchanged (`e2e.rs`: nano ORT bit-exact against
`65c75c8498be18675f140118953cb406`).

---

## 6. Deliverables

- `crates/inflect-tvm-kernel/scripts/tvm_compile_bundle.py` — model-
  agnostic wrapper around `tvm_compile.py` that reads `inter_channels`
  from `config.json`. New file; no edits to `tvm_compile.py` or
  `tvm_infer.py`.
- `crates/inflect-component-wasmos-host/tests/e2e_micro.rs` and
  `e2e_micro_tvm.rs` — new integration tests (§5).
- `docs/milestone-9.7-completion.md` — this document.
- `$INFLECT_TTS_ROOT/inference-nodejs/samples/micro-cpu-seed7.wav` —
  the Rust/ORT reference WAV the TVM tolerance test consumes.
- `$INFLECT_TTS_ROOT/inference-nodejs/models/micro-tvm/` — the TVM
  bundle. `.so` files are ~40 MB together; not committed to the
  cognition repo. `graph-io.json`, `compile-info.json`, and
  `encoder.patched.onnx` are regenerable from `tvm_compile_bundle.py`.

---

## 7. Merge-conflict warning

`tvm_compile.py`'s decoder `z_p` shape pinning at
`[1, 128, frame_count]` is nano-specific and doesn't generalize
without a `--inter-channels` flag (or a `config.json` read like the
one this milestone added at the wrapper level). Two parallel agents
are editing `tvm_compile.py` for autotuning (M9 §5 followup #4) and
native-FFI wiring (M9 §5 followup #2); coordinating on the
generalization would collide on the same file. The wrapper `tvm_
compile_bundle.py` sidesteps that until either of those merges lands,
at which point it's a mechanical fold-in — copy the two lines that
compute `inter_channels` into `tvm_compile.py`'s `compile_bundle`
function and delete the wrapper.

---

## 8. Follow-ups (deferred)

Same as M9 §5, unchanged by this sub-milestone:

1. **Micro TVM autotuning** — 218s CPU inference on the M5 sentence
   through the subprocess bridge. Same shape as nano's 14.8s: dominated
   by TVM default schedules, not by bridge overhead. Autotuning
   (M9 §5 followup #4) applies uniformly.

2. **Native FFI** — subprocess-per-invocation still fires per graph
   call. M9 §5 followup #2 unchanged.

3. **Tolerance narrowing** — sentence-exact compile dims collapse the
   boundary artifact, at the cost of one bundle per input shape.
   Optional if the shape-agnostic tolerance ever becomes objectionable.

4. **Bundle folding** — collapse `tvm_compile_bundle.py` into
   `tvm_compile.py` once the parallel-agent merge coordination allows
   (§7).

---

## 9. Reference

- [`docs/milestone-9-completion.md`](milestone-9-completion.md) —
  parent milestone; the nano path this doc mirrors.
- [`docs/milestone-1-baseline.md`](milestone-1-baseline.md) — the
  original Node/Rust divergence procedure and tolerance envelope.
- [`crates/inflect-tvm-kernel/scripts/tvm_compile_bundle.py`](../crates/inflect-tvm-kernel/scripts/tvm_compile_bundle.py)
  — new; the model-agnostic bundle compiler.
- [`crates/inflect-component-wasmos-host/tests/e2e_micro.rs`](../crates/inflect-component-wasmos-host/tests/e2e_micro.rs)
  — new; micro ORT regression control.
- [`crates/inflect-component-wasmos-host/tests/e2e_micro_tvm.rs`](../crates/inflect-component-wasmos-host/tests/e2e_micro_tvm.rs)
  — new; micro TVM tolerance-band gate.
