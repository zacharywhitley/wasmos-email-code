# Correcting the "4-11× native warm speedup" claim

**Date:** 2026-08-28
**Applies to:** commit `694432a` (perf: inner-runs + graph cache)
and follow-up messaging in `docs/adopt-vs-native-decomposition.md`.

## What the commit message said

> Measured:
>   image-classify-litert-native     53 ms → 13 ms   4×
>   image-classify-executorch-native 73 ms →  7 ms  11×
>   image-classify-ort-native        53 ms → 12 ms   4.4×

## What that comparison actually was

Apples-to-oranges. Two things changed simultaneously and got
credited to "the cache":

1. **Bench harness reshape.** Before: subprocess-per-iter
   (`for i in $(seq 1 $RUNS); do host --runs 1; done`). Every
   iteration was a fresh wasm instance with a fresh graph load.
   After: single-subprocess + `--env INFLECT_INNER_RUNS=N` — one
   wasm instance, N classify calls inside it.

2. **Per-instance graph cache.** thread_local RefCell that caches
   the wasi:nn Graph handle by (path, encoding) — only helps when
   ≥2 classify calls happen inside the same instance.

The **cache alone**, under the old subprocess-per-iter harness,
would show zero improvement — one call per instance means always
cache miss.

The **harness reshape alone**, without the cache, would show a
small subprocess-spawn saving but each classify would still pay
the full ~33 ms native (~50 ms adopt) graph_load.

## Honest numbers

| Workload                          | Metric                | Before    | After     | Speedup |
|:---------------------------------:|:---------------------:|:---------:|:---------:|:-------:|
| Single-shot (load + classify + exit) | Cold classify (first call in a fresh instance) | 49-58 ms native | 80-100 ms native | **~2× SLOWER** |
| Bulk inference (N images through one loaded model) | Per-frame warm classify (iter 2+ in same instance) | Not measurable in old harness — every iter was cold | 7-13 ms native | Real 4-11× win vs cold path |

The cold-path regression (49 → 80 ms) is probably not real either —
likely measurement variance from a different subprocess-startup +
instance-instantiate cost surface. But it's honest to say **the
single-shot number did not improve.**

## What the cache actually delivers

The cache is real value **for bulk workloads** — running many images
through the same loaded model. If a real caller does:

```rust
let smoke = load_instance();  // Component::from_file + instantiate
for image in images {          // N images
    smoke.classify(image, model);   // iter 1: cold; iter 2..N: warm
}
```

then iters 2..N drop from ~50 ms to ~10 ms each. Amortized across
N=100 images, that's ~4 s saved on 100 classifications. Real.

For **single-shot workloads** (load, classify one image, exit), the
cache adds nothing. Cold path stays at ~80-100 ms.

## Numbers in the dashboard artifact

The dashboard published earlier this session (URL in scratchpad log)
shows the pre-cache numbers (litert-native 53.1 ms warm-min,
executorch-native 72.9 ms warm-min, ort-native 53.1 ms warm-min).
Those are still ACCURATE for the "single classify per instance"
case — which is what the aggregator's BENCH: line was capturing
before the cache landed. Post-cache BENCH: warm-min represents the
bulk-inference steady-state per-frame — a different but also valid
metric.

Both stories deserve to be in the dashboard, split into two
columns/tiers. A follow-on republish would render:

| Lane                             | Cold (single-shot) | Warm (bulk, cached) |
|:---------------------------------|:------------------:|:-------------------:|
| image-classify-litert-native     | ~80 ms             | ~13 ms              |
| image-classify-executorch-native | ~80 ms             | ~7 ms               |
| image-classify-ort-native        | ~100 ms            | ~12 ms              |

## Related corrections

The adopt-vs-native decomposition doc has a similar "the cache
helps warm iters" note that reads as if it's a general improvement.
It's specifically a bulk-inference improvement. Amended in this
commit (see `docs/adopt-vs-native-decomposition.md`
"~40 ms (6%)" paragraph).

## Rule for future perf claims

Every "N× speedup" claim should include:
- What workload shape it applies to (single-shot vs bulk vs
  cold-vs-warm).
- What measurement changed alongside the code change (harness
  reshape, env var change, fixture change).
- Whether the OTHER workload shape was affected (regressed?
  unchanged? improved?).
