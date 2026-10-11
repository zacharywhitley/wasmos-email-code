# bench snapshots

Durable JSON snapshots of the cross-runtime MobileNetV2 aggregator
(`scripts/bench-mobilenetv2-all-runtimes.sh --json`) at notable points
in time. Useful for:

- Regression detection: `jq` a specific row's `inference_median_ms`
  across snapshots to spot perf drift.
- Hardware comparison: run the aggregator on a different machine, diff
  the JSON, see the per-runtime shift.
- Snapshot review: read one snapshot end-to-end to see the complete
  cross-runtime picture at a given date.

## Filenames

`mobilenetv2-YYYY-MM-DD.json` — MobileNetV2 workload, capture date.

## Schema

```json
{
  "runs": 2,
  "runtimes": {
    "<leg-name>": {
      "inference_median_ms": "<f>|-",
      "inference_min_ms":    "<f>|-",
      "wall_median_ms":      "<f>|-",
      "wall_min_ms":         "<f>|-",
      "argmax":              "<n>|-",
      "argmax_value":        "<f>|-",
      "notes":               "ok|SKIP|!argmax(gold=...)|..."
    },
    ...
  }
}
```

All values are strings ("-" for missing/SKIP). Consumers cast numerics
via `jq`'s `tonumber` as needed.

## Regenerating

```bash
bash scripts/bench-mobilenetv2-all-runtimes.sh --json \
  > docs/bench-snapshots/mobilenetv2-$(date +%Y-%m-%d).json
```

Or subset via `--legs=leg1,leg2` — the JSON output includes all 11
rows regardless (unselected ones show as `SKIP`), so the file shape
stays stable.
