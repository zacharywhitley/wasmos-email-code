# Phase 4 sign-off item #12 — 24-hour endurance soak

Load-bearing property: an execd host can run mixed workloads for 24 hours without leaking RSS, file descriptors, or OS threads.

The harness is the `soak` binary in `webmachine-execd`. It spawns concurrent `EmbeddedBackend` cells against the `webauthn-hello-broker` wasip2 guest (the same fixture the isolation-policy tests use) and drives them to completion in a mix that continuously exercises the catch_unwind + resource-limit + drop-cleanup paths.

## Running the harness

### Smoke (default CI loop)

```sh
cargo run -p webmachine-execd --bin soak -- --duration 30s
```

Exits 0 with `verdict: PASS` when the harness itself runs correctly. This is the commit-time gate — every diff to execd MUST pass this smoke before merge. Tolerances at 30 s duration are relaxed to accommodate wasmtime + tokio warmup on macOS; the assertion policy is duration-adaptive (see below).

### Nightly (bounded endurance)

```sh
cargo run -p webmachine-execd --bin soak --release -- --duration 6h
```

A six-hour run on the CI nightly cron — long enough for the strict `--rss-drift-max-pct 5.0` gate to hold if there's no leak, short enough to fit in one billing hour on the burst runners.

Add `--strict`-equivalent behaviour by pinning the tolerance flags explicitly:

```sh
cargo run -p webmachine-execd --bin soak --release -- \
  --duration 6h \
  --rss-drift-max-pct 5.0 \
  --fd-drift-max 5 \
  --thread-drift-max 5
```

Explicit CLI values override the duration-adaptive picker.

### Full 24 h (quarterly, before default-flip)

```sh
cargo run -p webmachine-execd --bin soak --release -- --duration 24h
```

Runs on the release engineer's dedicated bench box before every `execution.mode = embedded` default-flip decision. The `--duration ≥ 1h` path picks the strict 5 % / 5 / 5 tolerance automatically.

## Workload mix

Every cell starts with the hello-broker wasip2 guest. The workload dial routes each cell into one of three paths (default 90 / 5 / 5, override with `--normal-pct` / `--memory-pct` / `--panic-pct`; must sum to 100):

| Workload | Share | What it exercises                                                        |
|----------|-------|--------------------------------------------------------------------------|
| Normal   | 90 %  | prepare → start → guest runs → exit 0. Round-trip the full happy path.   |
| Memory   |  5 %  | `cell_memory_max_bytes = 1 MiB` — guest fails to instantiate; StopReason::Trap. Proves the per-Store ResourceLimiter still enforces after every hot cell. |
| Panic    |  5 %  | Panicking `HostWebauthnBroker` swapped in after prepare (via `__override_webauthn_for_test`) — a `.unwrap()` inside a host import lands in the guest-runner future's `catch_unwind` wrapper; StopReason::Panic. The `PanicTracker` records events at threshold 999 (above what any run will hit) so the watchdog exit is exercised in-code without terminating the harness. |

## Assertions

At end-of-run the harness compares the baseline (post-warmup + cooldown) sample against the final (post-run + cooldown) sample for three metrics:

* `rss_drift_within_5pct` — `(final_rss − baseline_rss) / baseline_rss` in percent, one-sided. Shrinkage is always PASS (a healthy system releasing pages to the OS is not a regression). Growth above the tolerance is FAIL.
* `fd_stable_within_5` — `final_fd − baseline_fd`, one-sided. Same shape.
* `thread_stable_within_5` — `final_thread − baseline_thread`, one-sided.

Any FAIL flips the top-level `verdict` to FAIL and the process exits non-zero.

### Duration-adaptive tolerance defaults

The strict sign-off gate is only meaningful over a real endurance window. Short smoke runs can't drive wasmtime's linear-memory allocator or the tokio blocking pool to true steady state on macOS, so the harness picks a tolerance by duration when no `--*-max-pct` / `--*-drift-max` flag is set:

| Duration          | RSS growth | fd growth | thread growth |
|-------------------|------------|-----------|---------------|
| ≥ 1 h  (sign-off) |   5 %      | +5        | +5            |
| ≥ 5 min           |  25 %      | +10       | +20           |
| < 5 min (smoke)   | 100 %      | +20       | +40           |

The `tolerances.source` field of the JSON summary reports `"duration-adaptive"` or `"cli"`.

### What a FAIL implies

* `rss_drift_within_5pct: FAIL` on a ≥ 1 h run — a memory leak somewhere in the embedded backend / runtime path. Rerun with `RUST_LOG=trace` and bisect against the last passing HEAD. Prime suspects: something holding a `Store` past its guest-runner-future, a growing pool inside wasmtime's Engine, a shared collection (`Vec<Cell>`?) that never trims.
* `fd_stable_within_5: FAIL` — usually a leak of the `tokio::io::duplex` write half, or a `DeviceKeyBroker` file handle that isn't dropped. Compare `/proc/self/fd` (linux) or `lsof -p $$` (macos) before and after a batch of hello-broker cells.
* `thread_stable_within_5: FAIL` — tokio blocking pool growing past its idle timeout, or a `spawn_blocking` that's holding on longer than expected. Suspect the wasm compile path in `EmbeddedBackend::prepare`.

## JSON summary

The harness writes one JSON object to stdout on exit. All values are numeric bytes / counts / percents unless noted.

```json
{
  "duration_secs": 86400,
  "cell_starts": 10032,
  "cells_completed": 9527,
  "cells_panicked": 501,
  "cells_trapped": 502,
  "cells_other_failure": 2,
  "cells_other_detail": {
    "interrupted": 0,
    "timeout": 0,
    "host_error": 2,
    "abandoned_by_poll_deadline": 0
  },
  "workload_mix": { "normal_pct": 90, "memory_pct": 5, "panic_pct": 5 },
  "concurrency": 10,
  "rss_bytes":    { "baseline": 45448192, "peak": 47251456, "final": 45521408, "drift_pct": 0.16 },
  "fd_count":     { "baseline": 42, "peak": 45, "final": 42, "supported": true },
  "thread_count": { "baseline": 8,  "peak": 12, "final": 8,  "supported": true },
  "assertions": {
    "rss_drift_within_5pct": "PASS",
    "fd_stable_within_5":    "PASS",
    "thread_stable_within_5": "PASS"
  },
  "tolerances": {
    "source": "duration-adaptive",
    "rss_growth_max_pct": 5.0,
    "fd_growth_max": 5,
    "thread_growth_max": 5,
    "growth_only": true
  },
  "verdict": "PASS"
}
```

Field notes:

* `cell_starts` — cells the launcher put into flight. May slightly exceed the `--starts` bound because the check races against in-flight increments.
* `cells_completed` — StopReason::ExitCode(0). The 90 % happy-path count.
* `cells_panicked` — StopReason::Panic. The catch_unwind boundary + `PanicTracker.record()` both fired.
* `cells_trapped` — StopReason::Trap. Includes the memory-cap tripping guests as well as any wasmtime trap from a real bug.
* `cells_other_failure` — sum of interrupted / timeout / host_error / abandoned. On a healthy 24 h run this stays at zero; anything else warrants an operator eyeball.
* `rss_bytes.drift_pct` — signed percent change from baseline to final. Positive = grew, negative = shrank.
* `*_count.supported` — `false` if the harness can't read the metric on this platform (only linux + macos are wired; other unixes report `false` and the assertion PASSes vacuously).

## CI integration

* Every commit: 30 s smoke via `cargo run -p webmachine-execd --bin soak -- --duration 30s`, gated in the existing execd CI job. Duration-adaptive tolerances (100 % / +20 / +40) mean this reliably passes when the harness is healthy.
* Nightly cron: 6 h bounded run, artifact-uploads the JSON summary. `--duration 6h` picks the strict `≥ 1 h` tolerances.
* Quarterly: 24 h run on a dedicated bench box, before every `execution.mode = embedded` default-flip decision. `--duration 24h` picks the same strict tolerances.

The three-tier cadence is intentional: 30 s catches "the harness itself broke" fast, 6 h catches most incremental leaks with a short-enough window to bisect, and 24 h is the true endurance signal.

## Implementation notes

* The harness uses `EmbeddedBackend` directly (not through `CellManager`) because the panic-injection accessor `__override_webauthn_for_test` is only reachable that way — same pattern the `isolation.rs::panic_containment_isolates_one_cell_of_five` test uses. The `PanicTracker` is constructed manually with threshold 999 and a no-op exit-fn so the full catch_unwind → notify path still fires without terminating the process.
* Workload selection is a splitmix64 PRNG seeded from `SystemTime::now()`; deterministic within a run given the same seed but no crypto is at stake.
* Warmup runs `concurrency × warmup_mult` cells at full concurrency (default `warmup_mult = 4`) with the SAME workload mix the main loop will exercise. This grows all wasmtime arenas + tokio blocking pool + DeviceKey filesystem cache so baseline reflects a warm system running the same load distribution.
* Baseline and final snapshots each observe after a `--cooldown-secs` (default 3 s) wait. Symmetric cooldowns keep the tokio blocking pool state comparable at both endpoints.
