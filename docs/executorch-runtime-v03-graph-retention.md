# ExecuTorch adopt v0.3 — graph-handle retention

Landed 2026-08-16 as commit `d70d6a7` on local `main` · unpushed.

Item 3 of the parked
[browser-deployment fan-out](executorch-browser-deployment-fanout-2026-08-14.md)
— `SessionCache` for the wasmtime host `executorch-native-host` so
back-to-back `session::load` calls with byte-identical `.pte`s reuse a
hydrated `executorch::module::Module` instead of re-spooling +
re-parsing every iteration. Closes the largest single component of
the adopt-lane's warm-path overhead vs the native-Rust parity target.

## Cache key choice — content-hash (blake3), not path+mtime

The `host:executorch-runtime@0.1.0` `session::load(bytes, delegate)`
verb takes RAW BYTES; there is no path on the WIT surface. That
constrains the key to something derivable from bytes alone.

Options considered:

| Key | Skips per hit | Per-load overhead | WIT change |
|---|---|---|---|
| `(path, mtime, size)` | tempfile write + Module::load | ~0 | new `load-by-path` verb OR unsafe path-hint |
| SHA-256 of bytes | tempfile write + Module::load | ~14 ms (14 MB @ 1 GB/s) | none |
| **blake3 of bytes** | **tempfile write + Module::load** | **~3 ms (14 MB @ 5 GB/s)** | **none** |
| tempfile-only cache | tempfile write only | ~3 ms | none |

blake3 wins: no WIT surface change, hash cost small vs saved cost,
collision safety identical to SHA-256 (256-bit output). A path-keyed
variant would need either a new `session::load-by-path(path, delegate)`
WIT verb (caller-visible surface extension — coordinated with the ORT
+ TVM sibling primitives per the joint-contract rule) or an unsafe
guest path hint the host can't verify.

`blake3` is already in `Cargo.lock` via transitive workspace deps —
adding it as a direct dep on `executorch-runtime-native` is a
zero-cost surface change.

## Design — pool-of-one per key

`SessionCache` is `Clone + Send + Sync` with Arc-wrapped internals.
Every `HostState` clones the same cache; iterations across a single
`executorch-native-host` process share the same map.

Per-key entry: `Mutex<Option<Module<'static>>>`. On `session::load`:

1. Hash bytes (blake3, ~3 ms on 14 MB `.pte`).
2. If cache hit AND the module slot is `Some(...)` → take it, hand
   to a new session that records the entry Arc for return-on-drop.
   **Skip tempfile write, skip `Module::new + module.load`.**
3. If cache miss OR the slot is `None` (concurrent session holds it) →
   fresh load: spool bytes to `NamedTempFile`, `Module::new`,
   `module.load(...)`. On cache-miss, populate the cache entry with
   the tempfile so future hits can reuse the mmap-backing file.
4. On `HostSession::drop`, if `cached_owner: Some(entry)`, return the
   module to the entry's mutex slot for the next hit.

Concurrent load with same key while a session still holds the module:
falls back to fresh load (bench-time cost, safety preserved).

`Module: Send` is verified against executorch 0.12.0
`src/module.rs:396`; not `Sync`. `Arc<Mutex<Option<Module>>>` gives
the send-across-threads shape without requiring Sync.

Tiered-VM paths (`session::load-by-handle`, `session::load-by-handles`)
DO NOT participate in the cache — they read bytes out of a TVM region,
and hashing the read-back bytes defeats the purpose (we've already
paid the read cost). A future revision may add a region-content
fingerprint the tvm-wasm allocator computes; today those paths remain
byte-transparent to v0.2.

## Files

- `crates/executorch-runtime-native/src/session_cache.rs` — the
  `SessionCache` module + unit tests
- `crates/executorch-runtime-native/src/lib.rs` — `ExecutorchSession`
  grew a `cached_owner: Option<Arc<CachedEntry>>` field;
  `ExecutorchRuntimeCtx` grew a `cache: Option<&SessionCache>` field;
  `HostSession::load` checks the cache; `HostSession::drop` returns
  the module to its entry
- `crates/executorch-native-host/src/native.rs` — `HostState` gained a
  `session_cache: SessionCache` field; `main()` creates one instance
  and clones into each iteration's `HostState`
- `crates/executorch-runtime-native/tests/session_cache_hit.rs` — new
  integration test (see below)
- `crates/executorch-runtime-native/Cargo.toml` — `blake3 = "1"` dep
- `scripts/bench-wasi-nn-executorch-adopt.sh` — new `--warm` flag

## Bench harness change

`bench-wasi-nn-executorch-adopt.sh` previously ran the host binary N
times as fresh subprocesses with `--runs 1` each — cold every
iteration because `SessionCache` lives in the process. The `--warm`
flag opts into a SINGLE subprocess with `--runs $RUNS`, so the cache
populated on iter 1 is hit by iter 2..N. The aggregator's
`provider=` tag becomes `wasi-nn-executorch-adopt-<leg>-warm` so
warm-mode numbers are distinguishable in the shootout.

Default behavior (no `--warm`) preserves the v0.2 subprocess-per-iter
shape byte-for-byte — cold-baseline numbers stay comparable across
the pre-v0.3 boundary.

## Warm-path measurement (2026-08-16, load 6.39/13.04/9.77 1m/5m/15m)

Both legs, N=5, MobileNetV2 fp32 xnnpack (CPU) + coreml (GPU),
argmax=904 verified on every iter.

**adopt-cpu**:

| Mode | Cold inference | Warm inference median | Warm wall median | Argmax |
|---|---|---|---|---|
| Cold (subprocess-per-iter) | 59.30 ms | 57.95 ms | 63.23 ms | 904 ✓ |
| **v0.3 --warm (SessionCache hit)** | **64.40 ms** | **42.70 ms** | **48.13 ms** | **904 ✓** |
| Native-Rust parity target | — | 4.48 ms | — | 904 ✓ |

Gap closure: **58 → 42.70 ms warm**, a **26 %** reduction in
per-iter overhead. Adopt-cpu vs native-rust ratio drops from **~12×**
to **~9.5×**.

**adopt-gpu (CoreML)**:

| Mode | Cold inference | Warm inference median | Warm wall median | Argmax |
|---|---|---|---|---|
| Cold (subprocess-per-iter) | 78.70 ms | 55.40 ms | 58.53 ms | 904 ✓ |
| **v0.3 --warm (SessionCache hit)** | **80.00 ms** | **23.05 ms** | **25.95 ms** | **904 ✓** |
| Native-Rust parity target | — | 0.47 ms | — | 904 ✓ |

Gap closure: **55.6 → 23.05 ms warm**, a **58 %** reduction. Adopt-gpu
vs native-rust ratio drops from **~120×** to **~49×**. The GPU win is
dramatic because CoreML delegate compile is the biggest single
per-iter cost — retention pays off proportionally to what it lets us
skip.

(Absolute cold numbers on both legs are elevated over the pre-v0.3
54/56 ms baseline because system load is elevated — 6.39 vs prior
under-1.0 quiescent measurements. The relative COLD→WARM reduction is
the load-invariant number.)

## What v0.3 does NOT close

The remaining warm-path gap (adopt-cpu 42.7 ms vs native-rust 4.48 ms,
adopt-gpu 23.05 ms vs 0.47 ms) is per-iter overhead OUTSIDE
`session::load`:

1. **Guest reads 14 MB `.pte` from `wasi:filesystem` every iter** — the
   fastest fix would be a guest-side byte cache (in-process persistent
   `Arc<Vec<u8>>`), but the smoke consumer is stateless.
2. **Guest passes bytes to `session::load` as `list<u8>`** — the host
   copies from linear memory into `Vec<u8>` before hashing. Copy
   cost is ~14 MB / 20 GB/s = <1 ms so this is minor.
3. **blake3 hash of 14 MB bytes on every load** — ~3 ms. Unavoidable
   given the content-hash key choice.
4. **`init_execution_context` + `compute` + output serialization** —
   ~5-6 ms CPU / ~0.5 ms GPU baseline (matches native-rust). This is
   the irreducible per-iter work.
5. **Wasm instantiate + `wasi:cli/run.run()` startup** — ~2-3 ms.

Further closure requires guest-side changes (retain graph handle
across iterations, or pre-load bytes once) OR a satisfier-level
cache. Both are outside v0.3 scope. See
[cross-provider-shootout.md](cross-provider-shootout.md) §ExecuTorch
for the deployment matrix implications.

## Correctness

`argmax=904` on every iter across both legs, both --warm and cold
modes. Exact match to `executorch-bench-native` (5170bef) and to the
prior v0.2 adopt-lane numbers. The cache is byte-transparent: hitting
the cache returns the SAME hydrated `Module` a fresh load would have
built, and byte-identical `.pte` bytes deterministically hash to the
same key.

## Test coverage

Three-tier test structure:

1. **Unit tests** (`session_cache.rs::tests`, 3 tests) — cover the
   map surface (`hash_bytes` determinism, empty-cache behavior,
   `Clone` shares state) without linking a real `Module`. Run on any
   dev machine.
2. **Integration test** (`tests/session_cache_hit.rs`, 2 tests) —
   exercise the full `HostSession::load` path with the real
   MobileNetV2 fixture and a real `executorch::module::Module`. Gated
   on `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` + fixture presence, so
   `cargo test` still passes on machines without an ExecuTorch
   install. Covers same-bytes HIT + different-bytes MISS + `cache:
   None` opt-out.
3. **Bench-verified end-to-end** — `bench-wasi-nn-executorch-adopt.sh
   --warm --runs=5 --legs=cpu,gpu` — 10/10 iters argmax=904, cold/warm
   split visible in aggregated `BENCH:` line.

Existing 48-test executorch-runtime-native suite: all green post-
retention. No behavior change on the uncached path (`cache: None`).

## Cross-refs

- [`executorch-browser-deployment-fanout-2026-08-14.md`](executorch-browser-deployment-fanout-2026-08-14.md)
  §"Item 3" — the parked scope this closes
- [`cross-provider-shootout.md`](cross-provider-shootout.md)
  §ExecuTorch — deployment matrix (adopt-cpu-warm / adopt-gpu-warm
  numbers updated)
- `crates/executorch-runtime-native/src/session_cache.rs` —
  implementation
- `crates/executorch-runtime-native/tests/session_cache_hit.rs` —
  integration test

## Coordination note

`executorch-native-host` + `executorch-runtime-native` are peer-shared
territory (Lane 2 f16 work at `feat/executorch-runtime-native-f16-support`
`6a0c73e`, plus peer's uncommitted README changes in the runtime crate
that were stashed on `gliner-medium-green` for this landing). v0.3
touches:

- Session construction (grew two fields — `cached_owner` +
  `_backing_file` moved from `NamedTempFile` to `Option<NamedTempFile>`)
- `HostSession::load` (front-end cache check + populate)
- `HostSession::drop` (return-to-cache)
- `HostSession::load_by_handle` / `load_by_handles` (session
  construction site — updated to `cached_owner: None`, no behavior
  change on those paths)
- `ExecutorchRuntimeCtx` (grew `cache: Option<&SessionCache>`)

Peer's f16 tensor-conversion paths are untouched. The session-carrier
extension is additive; peer's f16 branch will rebase cleanly on the
two new fields.
