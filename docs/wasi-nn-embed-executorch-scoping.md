# wasi:nn embed-executorch lane — SUPERSEDED

**Status:** SUPERSEDED 2026-08-29. The `embed-executorch-native`
lane went LIVE at commit `c493a96` via a hand-written torch.export
recipe. See `docs/wasi-nn-embed-lane.md` for the live-lane
documentation.

## What happened

The optimum-executorch path scoped in the original version of this
doc hit walls (v1.1.0 has no `feature-extraction` task recipe;
`--task fill-mask` exports the MLM head instead of last_hidden_state,
+ satisfier expects positional `input_N` names not BERT-family
aliases).

Both walls resolved:

1. **Hand-written torch.export recipe** at
   `scripts/export-e5-small-v2-pte.py` produces a 133 MB .pte that
   emits last_hidden_state at `[1, 128, 384]` — bit-identical
   `first_token_sum=-4.2292` vs the ORT/LiteRT lanes.
2. **BERT-named-input aliases** added at commit `c493a96` to
   `crates/executorch-runtime-native/src/native/names.rs`
   (`resolve_input_index`). Accepts `input_ids` -> 0,
   `attention_mask` -> 1, `token_type_ids` -> 2 alongside the
   original `input_N` convention.

## Measured (2026-08-29, 128-token padded, warm-min)

```
embed-executorch-native   31.8 ms   first_token_sum=-4.2292  ← fastest embed lane
embed-litert-xnnpack      97.6 ms   first_token_sum=-4.2292
embed-ort-native         555.2 ms   first_token_sum=-4.2292
embed-litert-native    10071.4 ms   first_token_sum=-4.2292
```

## Live-lane docs

- `docs/wasi-nn-embed-lane.md` — 4-lane embed trilateral+ (all live)
- `scripts/bench-native-wasi-nn-embed-executorch.sh` — bench driver
- `scripts/compose-wasi-nn-embed-executorch-native.sh` — wac plug recipe
- `scripts/export-e5-small-v2-pte.py` — the hand-written export
