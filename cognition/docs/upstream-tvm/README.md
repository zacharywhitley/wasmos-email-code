# Upstream TVM bug reports

Three Relax ONNX frontend bugs on TVM 0.25.0 that fired on the Inflect
nano encoder. All three are filed upstream; the M9 encoder block was
resolved by rewriting the ONNX graph rather than patching TVM (see the
2026-07-28 update in [`docs/milestone-9-completion.md`](../milestone-9-completion.md)).

## Current disposition

- Bugs 1 & 2 have viable in-frontend patches (spelled out in the
  reports). They fire only under compile flags we don't currently use
  (`onnxsim`-disabled and `keep_params_in_input=True` respectively),
  so cognition doesn't need them merged.
- Bug 3 is structural — a runtime tensor `Range.limit` can't be lifted
  to a compile-time `PrimExpr`. My "Suggested patch" in the report was
  speculative and doesn't work end-to-end (see the comment I posted on
  #20064). Real fix requires extending `relax.op.arange` to accept a
  rank-0 tensor for `limit` (with dynamic output shape) or adding a
  `relax.op.dynamic_arange`. We worked around it at the ONNX layer:
  `crates/inflect-tvm-kernel/scripts/patch_encoder.py` replaces
  runtime-limit Ranges with `Constant(max_frames)`. Bounded fixed-
  length buckets, semantically correct for TTS.

## Files

| File | Upstream | Bug | Severity | Fix complexity |
| --- | --- | --- | --- | --- |
| [bug-3-range-runtime-call-limit.md](bug-3-range-runtime-call-limit.md) | [apache/tvm#20064](https://github.com/apache/tvm/issues/20064) | `Range._impl_v12` rejects runtime `Call` for `limit` | **High** — structural, no user workaround | ~3-line patch |
| [bug-1-binarybase-symbolic-primvalue.md](bug-1-binarybase-symbolic-primvalue.md) | [apache/tvm#20065](https://github.com/apache/tvm/issues/20065) | `BinaryBase.base_impl` calls `.item()` on TIR `PrimExpr` | Minor — `onnxsim` workaround | ~5-line patch |
| [bug-2-split-initializer-classification.md](bug-2-split-initializer-classification.md) | [apache/tvm#20066](https://github.com/apache/tvm/issues/20066) | `Split._impl_v13` rejects initializer-backed splits under `keep_params_in_input=True` | Minor — `keep_params_in_input=False` workaround | ~5-line patch |

Filed 2026-07-28.

## Filing procedure

All three filed via `gh issue create -R apache/tvm --title "$TITLE" --body-file
"$FILE"` in the order above (bug 3 first — highest severity, only one
without a workaround). Titles were taken from the `<!-- Title: … -->` line
at the top of each report; the HTML comment header was stripped from the
body with `awk '/^-->/{p=1; next} p'`.

## Fork fallback (not currently needed)

Kept documented in case future models exercise bugs 1 or 2, or in case
`patch_encoder.py`'s heuristic misclassifies a Range on a new model.
Fork would live at `tegmentum/tvm`; branch `cognition-relax-onnx-fixes`
would carry bugs 1 & 2 patches (which do work as-written in the
reports). Bug 3 wouldn't be in that branch — it needs the real design
work described above.
