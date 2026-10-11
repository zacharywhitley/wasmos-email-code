# TVM 0.25 Metal codegen bug — upstream filed

## Filing

- **Date:** 2026-08-18
- **Upstream issue:** https://github.com/apache/tvm/issues/20157
- **Title:** `[Bug][Metal] Metal codegen produces silently-wrong output on a HiFi-GAN-style Relax graph (cosine 0.756 vs LLVM 1.0000)`
- **Labels:** `type: bug`, `backend:metal`, `needs-triage`
- **Companion repo (public):** https://github.com/zacharywhitley/tvm-metal-codegen-bug-repro
  hosts the synthetic-weight ONNX (`minimum_repro_synthetic.onnx`,
  3.4 MB), the LLVM oracle output (`expected_output_synthetic.{f32,npy}`),
  and the self-contained `repro.py` driver.

## Synthetic-weight verification

The upstream-publishable variant replaces all 68 float initializers
of the 174-node reproducer with i.i.d. `N(0, 0.1)` samples (fixed
seed).  Non-float initializers (13 shape/axis/index int64 constants
consumed by Slice/Split/Concat) are left untouched — those are
structural inputs, not weights.

Metadata scrubbed: producer set to `tvm-metal-codegen-bug-repro`,
graph name to `tvm_metal_codegen_bug_repro_synthetic`, doc_string
rewritten, metadata_props emptied.  Grep of the serialized model
confirms no "nano", "vits", "VITS", "tegmentum", "cognition",
"inflect", "zachary", "hifi" tokens remain (only the "HiFi-GAN-style"
literal in the new doc_string, which is a structural description of
a public architecture).

Bug reproduces on synthetic weights:

| Backend | vs LLVM oracle | max_abs_delta | RMS(delta) / RMS(oracle) |
|---|---|---|---|
| LLVM  | cosine = 1.000000 | 0.00 | 0% |
| Metal | **cosine = 0.755631** | **4.0493** | **75.9%** |

Byte-exact deterministic across 8 consecutive fresh-subprocess runs
(SHA-256 of Metal output identical every time).  The bug is
qualitatively the same as with trained weights (cosine=0.802) but at
slightly stronger magnitude — confirming the bug is a stacked-depth /
scheduling / memory-reuse interaction, not a weight-dependent
numerical accident.

Distribution sweep (see
`scratchpad/try_distributions.py` in the session scratchpad) informed
the choice of `N(0, 0.1)`:

| Distribution | cosine | max_abs_delta | RMS(delta) |
|---|---|---|---|
| N(0, per-tensor std) *(~0.05 avg)* | 0.9938 | 8.6e-02 | 11% |
| **N(0, 0.1)** *(chosen)* | **0.7556** | **4.05** | **76%** |
| N(0, 0.3) | 0.0328 | 1.02e+03 | 140% |
| U(-0.5, 0.5) | 0.2362 | 999 | 119% |

`N(0, 0.1)` maximises the correctness signal without pushing
intermediate activations out of the tanh/sigmoid linear regime.

## Expected impact

Per [`docs/cross-provider-shootout.md §8.5`](cross-provider-shootout.md)
item 1, if upstream fixes the Metal codegen and cognition can quote a
native-TVM-Metal baseline for the VITS decoder:

- **Today** (LLVM baseline): "cognition adopt is 1.5-3.0× faster than
  native TVM CPU."
- **With Metal fixed** (extrapolated at ~70 ms warm inference): "native
  TVM Metal is ~11× faster than cognition adopt" — a material
  correction to §8's cross-provider narrative.

The 11× is directional; a real number needs the fix landed and a
re-run of the shootout §8.1 subprocess-per-iter harness against the
tuned-Metal path.

## Files touched (cognition side, local-only)

- `docs/tvm-metal-codegen-bug-repro/minimum_repro_synthetic.onnx` (new)
- `docs/tvm-metal-codegen-bug-repro/expected_output_synthetic.f32` (new)
- `docs/tvm-metal-codegen-bug-repro/expected_output_synthetic.npy` (new)
- `docs/tvm-metal-codegen-bug-repro/repro.py` — accepts `--model FLAG`,
  defaults to synthetic
- `docs/tvm-metal-codegen-bug-repro/README.md` — publishable vs
  internal variants, filing status, new correctness table
- `docs/tvm-metal-codegen-bug-repro/UPSTREAM_DRAFT.md` — rewritten
  with synthetic-weight numbers, companion repo link
- `docs/cross-provider-shootout.md §8.5` — filed upstream note
- `docs/tvm-metal-upstream-filed.md` (this file)

## Next actions (deferred)

- Watch for triage on `apache/tvm#20157`; capture any pass-pointer
  or bisection-anchor request in follow-up commits under
  `docs/tvm-metal-codegen-bug-repro/`.
- If upstream fixes land in `main` / 0.26, rerun `repro.py` against
  the fixed wheel and update the correctness tables — expected result
  is `cosine >= 0.9999` on both LLVM and Metal.
- If the fix lands within the shootout re-run window, capture
  native-TVM-Metal warm numbers for the §8 matrix and revise the
  cross-provider narrative per §8.5 item 1.
