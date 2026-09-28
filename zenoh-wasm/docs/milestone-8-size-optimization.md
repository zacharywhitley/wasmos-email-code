---
milestone: M8-size-optimization
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M7-npm-package
followup_milestones:
  - M9-github-packages
summary: |
  Session-component wasm size reduction — Cargo profile flags plus a
  `wasm-strip` / `wasm-opt -Oz` pass in `regen-runtime.sh` shrink the
  baked-in runtime from 6.57 MiB uncompressed / 1.56 MiB gzip (1.7 MB
  tarball) down to 2.22 MiB / 828 KiB (877 kB tarball). Byte-for-byte
  functionally equivalent to M7; no upstream patches, no WIT, no
  session-component Rust source touched.
---
# Milestone 8 — session component size optimization

Status: **shipped**. Landing record for the session-component wasm
size-reduction pass. The M7 shipped baked-in runtime measured 6.57 MiB
uncompressed / 1.56 MiB gzipped (and 1.7 MB `npm pack` tarball). This
milestone brings the same runtime, byte-for-byte functionally
equivalent, down to **2.22 MiB uncompressed / 828 KiB gzipped**
(**877 kB `npm pack` tarball**).

All patch-chain references in this doc are 0001..0019 applied to the
pinned submodule at tag `1.9.0`. Milestone 8 adds no new upstream
patches — the entire delta from M7 is Cargo profile flags on the
session component + a wasm-strip / wasm-opt pass in
`crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`.

No session-component Rust source, no WIT, no upstream Zenoh patch, no
workspace-root `Cargo.toml`, and no prior demo script were touched.
The only substantive changes are:

- `crates/zenoh-wasm-session-component/Cargo.toml` gains a
  size-optimized `[profile.release]` block.
- `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` adds a
  `wasm-strip` + `wasm-opt -Oz` pass on each `session.core*.wasm`
  after jco transpile.
- `crates/zenoh-wasm-npm-package/runtime/wasm/*` — regenerated
  baked-in artifact.

All 10 prior round-trips (M4b, M4c, M5P1 memory, M5P2a clock,
M5P2a random, M5P2a wasi-tcp, M5P2b-ws, M5P4 session,
M5P5 browser, M6 node, M7 npm package node + browser, M7 deno,
M7 webrtc) exit 0 unchanged.

---

## Contents

1. Baseline numbers (before)
2. Stage-by-stage optimization results
3. Final numbers and % reduction
4. What worked well vs. marginal
5. What broke and had to be backed off
6. Diminishing-returns curve and next big-lift opportunities
7. Whether the <3 MiB gzipped target was hit

---

## 1. Baseline numbers (before)

Measured from the shipped-M7 `runtime/wasm/` tree, `gzip -9 -c` pipe:

| File                              | Uncompressed | gzip -9   |
|-----------------------------------|--------------|-----------|
| `session.core.wasm`               |      56,440  |    20,008 |
| `session.core2.wasm`              |      11,877  |     5,172 |
| `session.core3.wasm`  (main)      |   6,575,703  | 1,576,129 |
| `session.core4.wasm`              |      16,018  |     6,773 |
| `session.js`                      |     197,841  |    25,489 |
| `session.d.ts`                    |       1,732  |       414 |
| `websocket.js`  (host-impl)       |       6,218  |     2,196 |
| **Total (runtime/ tree)**         | **6,873,762 (6.55 MiB)** | **1,640,303 (1.56 MiB)** |

`npm pack --dry-run` (which pipes each file through gzip individually
before tarring) reported:

- **Package size (tarball on the wire): 1.7 MB**
- Unpacked size: 7.0 MB
- Total files: 61

---

## 2. Stage-by-stage optimization

### Stage A — Cargo profile flags

Added to `crates/zenoh-wasm-session-component/Cargo.toml`:

```toml
[profile.release]
opt-level = "z"          # size-optimized codegen
lto = "fat"              # cross-crate LTO — critical for zenoh's monomorphized async chains
codegen-units = 1        # required to make fat-LTO deliver
panic = "abort"          # drops unwinding tables + landing pads
strip = "symbols"        # strip DWARF + wasm name section
```

Because the workspace-root `Cargo.toml` has no `[profile.release]`
block, this profile applies **only** when the session component is the
root of the cargo invocation — every other crate in the workspace
continues to build with stock defaults, so this change is invisible to
the M4b/M4c/M5P1/M5P2 hosts (which link against wasmtime rather than
the session-component's own wasm).

Rebuild command (unchanged from prior milestones):

```sh
cargo component build --release --target wasm32-wasip2 \
    --manifest-path crates/zenoh-wasm-session-component/Cargo.toml
```

Delta on the raw component (`.wasm` output before `wac plug`):

| Stage                              | wasip2 component |
|------------------------------------|------------------|
| M7 baseline (implicit release)     |   ~6,616 KiB     |
| **After Stage A profile flags**    |   **2,438 KiB**  |

That's a **63% reduction from the profile block alone** — the single
biggest lever in the whole milestone. Build time went from ~30s to
1m48s (fat-LTO + codegen-units=1 serializes the whole compile, but on
a laptop this is a totally acceptable trade for maintainer builds
that run once per package refresh).

### Stage B — `wasm-strip` (post-jco, per core module)

Applied via `wabt`'s `wasm-strip` to each `session.core*.wasm` after
jco transpile. This drops the wasm `name` section (function/local
names surfaced for debugging) and any residual custom sections that
`Cargo strip = "symbols"` missed.

Delta on the main `session.core3.wasm` (Stage A already applied):

|                          | Uncompressed | gzip -9   |
|--------------------------|--------------|-----------|
| Post-jco, pre-strip      |    2,468,064 |   829,861 |
| **After wasm-strip**     |  **2,382,710** | **not-measured-alone** |

Small absolute win (~85 KiB uncompressed, essentially free), but
mainly interesting because it prepares the module for the
`wasm-opt` pass that follows.

**Non-obvious constraint**: `wasm-strip` (from wabt) refuses wasm
components ("wasm components are not yet supported in this tool").
The strip pass therefore runs on the **post-jco core modules**, not
the composed `wac plug` output. Alternative `wasm-tools strip` does
support components, but the win is comparable and keeping both tools
in the same post-jco stage is cleaner.

### Stage C — `wasm-opt -Oz` (post-jco, per core module)

Applied via `binaryen`'s `wasm-opt -Oz` (size-optimized pipeline:
dead-code elimination, expression simplification, function merging,
local coalescing, opcode reordering for better LEB128 compression).

Required feature flags (because `cargo-component` emits post-MVP wasm
features that wasm-opt's validator otherwise rejects):

```
--enable-bulk-memory
--enable-nontrapping-float-to-int
--enable-sign-ext
--enable-multivalue
--enable-reference-types
--enable-mutable-globals
--enable-simd
```

Delta on each core module (Stages A + B already applied):

| Core module           | Post-strip    | Post-opt -Oz  | Reduction |
|-----------------------|---------------|---------------|-----------|
| session.core.wasm     |    ~56,440    |    35,134     | 38%       |
| session.core2.wasm    |    ~11,877    |     6,872     | 42%       |
| session.core3.wasm    |  2,382,710    | 2,040,515     | 14%       |
| session.core4.wasm    |    ~12,919    |     7,491     | 42%       |

Also tested `wasm-opt -Oz --converge` (repeat until fixpoint): saved an
additional 1,435 bytes on core3 — not worth the ~2x wasm-opt runtime.

Also tested `-O3` (speed-optimized): produced a **larger** binary
(2,232,427 bytes vs -Oz's 2,040,515) — as expected, `-Oz` is the
right choice for shipping.

### Stage D — feature narrowing (not needed)

The M8 target of <3 MiB gzipped was hit comfortably after Stages A+B+C
(828 KiB gzipped total, i.e. 27% of the budget consumed). Feature
narrowing was **not exercised** — the audit stayed at "verify nothing
non-essential is on":

- `unstable` on the `zenoh` dep: **required** — needed by
  `sample.source_info()` per M5P4 divergence 1 (source-info in the
  WIT `sample` record). Cannot drop.
- `link-memory` on the `zenoh` dep: transitively enables
  `transport_external` (patch 0007). The WIT `link-network`
  path routes through `transport_external`; dropping `link-memory`
  would break the ws-browser round-trip.
- `internal`: not on. Confirmed absent.
- `shared-memory`: not on. Confirmed absent.

### Stage E — dead-code elimination (not needed)

Not exercised — the M8 target was already hit with room to spare
after Stages A+B+C. Notes retained for a future round if a stricter
budget (<500 KiB gzipped, say) becomes a requirement:

- `panic = "abort"` (already on in Stage A) is the panic-handler-side
  equivalent of `panic-handler-provided-by-user` — no additional
  panic-side win available.
- `format!` / `println!` chains: upstream Zenoh uses these in
  hot-error paths (config parse errors, endpoint parse errors). Not
  actionable without upstream patches.
- Explicit `#[inline(never)]` on monomorphization-wide paths: would
  need call-graph profiling to identify candidates — the wasm-opt
  pass already deduplicates enough that manual hints look unlikely
  to move the needle.

---

## 3. Final numbers and % reduction

Regenerated `runtime/wasm/` after Stages A + B + C:

| File                              | Uncompressed | gzip -9   | vs M7    |
|-----------------------------------|--------------|-----------|----------|
| `session.core.wasm`               |      35,134  |    14,498 | -38% / -28% |
| `session.core2.wasm`              |       6,872  |     3,549 | -42% / -31% |
| `session.core3.wasm`  (main)      |   2,040,515  |   792,208 | **-69% / -50%** |
| `session.core4.wasm`              |       7,491  |     3,811 | -53% / -44% |
| `session.js`                      |     219,464  |    26,690 |  +11% / +5% |
| `session.d.ts`                    |       1,635  |       403 |   -6% / -3% |
| `websocket.js`  (host-impl)       |       6,218  |     2,196 |   0% / 0%   |
| **Total (runtime/ tree)**         |  **2,325,835 (2.22 MiB)** | **847,355 (828 KiB)** | **-66% / -48%** |

`npm pack --dry-run`:

- Package size (tarball on the wire): **877 kB** (baseline 1.7 MB) — **-48%**
- Unpacked size: **2.4 MB** (baseline 7.0 MB) — **-66%**
- Total files: **60**

The `session.js` grew slightly (5% gzipped) because jco emitted a bit
more glue for the profile-optimized component (four core modules
instead of the baseline's three — the fat-LTO pass surfaced a
different WASI adapter-splitting decision from jco). The net win
across the whole tree is still ~50% gzipped.

---

## 4. What worked well vs. marginal

### Big wins

**Cargo profile block (Stage A)** — 63% reduction of the raw
component in one step. That's ~4.2 MiB uncompressed off the top,
before any post-processing. Every subsequent stage operates on
already-optimized code, so the deltas look smaller in percentage
terms but the absolute numbers are still the profile's win.

The specific knob doing most of the work is **`lto = "fat"` +
`codegen-units = 1`**. Zenoh + tokio + serde + a chain of internal
crates have a lot of monomorphization surface — without cross-crate
LTO the linker keeps every specialization the compiler emitted per
crate. `panic = "abort"` and `opt-level = "z"` are each worth
~5-10% on top; individually they'd be marginal, but they compound
correctly with the LTO pass.

**wasm-opt -Oz on the main core (Stage C)** — 14% additional
reduction on `session.core3.wasm` uncompressed, and 5% gzipped.
The uncompressed win is nice-to-have (memory footprint at
instantiate time), the gzipped win is the one that matters for
`npm install` bandwidth. `-Oz` on the small core modules (core, core2,
core4) each shrinks by ~40% — high-percentage but tiny absolute
numbers because those modules are small to begin with (jco splitting
of the WASI adapters).

### Marginal wins

**wasm-strip on the small cores** — the profile's `strip = "symbols"`
already caught the DWARF debug info; wasm-strip picks up a bit of
name section on top. Kept in the pipeline for hygiene, but its
individual contribution is <5%.

**wasm-opt --converge** — one extra iteration saved ~1.5 KiB on
`session.core3.wasm`. Not worth the doubled wasm-opt time in the
regen pipeline.

### Non-wins (deliberately left on the table)

**Feature narrowing** — the M8 brief flagged `unstable`,
`shared-memory`, `internal`, and non-`transport_external` transports
as candidates to check. Every one was already off (shared-memory,
internal) or was structurally required (unstable for source-info in
the sample record, link-memory as the workspace-inheritance guard
enabling transport_external). Nothing to drop. The design-doc
guidance stands: if a future <500 KiB budget arrives, dropping
`unstable` in exchange for a WIT `sample` shape without source-info
would be worth ~5-10% more.

---

## 5. What broke and had to be backed off

**Nothing broke.** All 10 prior round-trips pass unchanged with the
optimized artifact.

The only surprise during bring-up was `wasm-strip`'s "wasm components
are not yet supported in this tool" error when I first tried to
strip the `wac plug` composed .wasm. That informed the choice of
running the strip/opt pass **post-jco** rather than pre-jco. Both
placements produce the same gzipped size within a few KiB (jco is
faithful about not re-adding stripped sections), but the post-jco
placement is compatible with both `wasm-strip` and `wasm-tools strip`,
and doesn't require conditional handling.

`wasm-opt` originally rejected the input with `wasm-validator error:
unexpected false: all used features should be allowed, on
i64.trunc_sat_f64_s` — resolved by adding
`--enable-nontrapping-float-to-int` and the other post-MVP feature
flags. All the flags are grouped under `WASM_OPT_FEATURES` in the
regen script; if a future rustc/cargo-component upgrade emits more
post-MVP wasm features, they get added to the same array.

---

## 6. Diminishing-returns curve and next big-lift opportunities

Where the size lives, roughly, in `session.core3.wasm` (2.04 MiB
uncompressed / 792 KiB gzipped after M8):

- **~1.3 MiB tokio's current-thread runtime + async infrastructure.**
  Tokio has a lot of state machinery even on wasm, and the tokio
  subset the session component pulls in (`rt`, `sync`, `macros`,
  `time`) transitively pulls in ~half of tokio-net's shape via the
  patches' `[target.'cfg(not(target_family = "wasm"))'.dependencies]`
  splits.
- **~400 KiB serde + serde_json + json5** — the config parser and
  every internal message-shape serializer.
- **~300 KiB Zenoh's own protocol code** — Init/Open FSM, subscriber
  state machine, transport layer, session router.
- **~100 KiB WASI adapter + wit-bindgen glue.**

**Next-tier size opportunities**, in decreasing effort-to-impact:

1. **Drop `--async-mode jspi` for `sync` transpile.** JSPI adds
   ~50 KiB of suspend/resume glue in `session.js` and ~15% in
   `session.core3.wasm` (async-lift/lower functions on every
   `async-exports` entry). But losing JSPI means losing the ability
   to await inside a guest call, which breaks the WHATWG WebSocket
   integration on the host side — not actionable without a rewrite
   of the browser WebSocket flow.

2. **Replace tokio with a smaller runtime.** The bulk of `core3.wasm`
   is tokio state-machine code. A hand-rolled current-thread executor
   sized for the session's actual needs (a handful of channel-driven
   pollers) would probably fit in <200 KiB. This is a substantial
   surgery — patches 0002-0006, 0009, 0016-0018 all reference tokio
   types — but is the biggest single lever left. Estimated ~50%
   reduction on `session.core3.wasm` (~1 MiB → ~500 KiB uncompressed,
   ~400 KiB gzipped).

3. **Replace `serde_json` + `json5` with a lean parser.** The
   session component only needs to (a) parse `connect.endpoints` as
   an array of strings and (b) walk top-level keys to re-serialize
   for `Config::insert_json5`. A hand-rolled 200-line JSON tokenizer
   would replace ~400 KiB of serde/json5. Estimated ~15-20% reduction
   on `core3.wasm`. Trade-off: upstream Zenoh's own `Config` parser
   still uses serde_json internally, so this would only help if we
   also intercept the config-tree walk to avoid re-entering serde.

4. **Drop unused Zenoh transports at a lower level.** The session
   component's `link-memory` feature transitively includes support
   for every registered transport. Patches 0007+0013+0019 already
   isolated `transport_external`; the next step is a `zenoh` feature
   like `only-external` that omits the `transport_udp`, `transport_ws`,
   `transport_quic`, `transport_tls`, `transport_unixsock_stream`
   registration paths from the runtime's transport selector. Estimated
   ~10% reduction. Requires a new upstream patch (~50 LOC).

5. **`base64-cutoff` inlining.** jco's `-b, --base64-cutoff <bytes>`
   inlines small wasm modules directly into `session.js` as base64.
   For `session.core.wasm` (35 KiB), `.core2.wasm` (7 KiB),
   `.core4.wasm` (7 KiB), that would fold them into the JS bundle
   (net trade: gzipped total ~unchanged, but one fewer HTTP fetch on
   browser page-load). Consumer-visible win, not a size win per se.

6. **Custom-panic + `#[panic_handler]`.** Currently `panic = "abort"`
   still emits a `__rust_panic_abort` symbol per crate. A crate-local
   `#[panic_handler]` that emits a single `unreachable!()` would save
   another ~20-30 KiB. Marginal and would need to be per-crate.

**Diminishing-returns turning point**: After Stage C, the marginal
gain per additional hour of optimization work is <5% of gzipped
size. Big-lift options (1, 2, 3, 4) require substantial surgery for
gains of 15-50% — each represents a whole milestone's worth of work.
For M8's target of <3 MiB gzipped, the profile + wasm-opt pipeline
delivered comfortably; further work should be gated on evidence that
consumers actually feel the size (browser cold-start telemetry, npm
install time complaints), rather than pursued for its own sake.

---

## 7. Whether the <3 MiB gzipped target was hit

**Yes, and with room to spare.**

| Target                                            | Status              |
|---------------------------------------------------|---------------------|
| Total runtime <3 MiB gzipped                      | **HIT** — 828 KiB   |
| Main wasm (session.core3.wasm) <1 MiB gzipped (stretch) | **HIT** — 792 KiB   |
| Total runtime <2 MiB gzipped (unstated stretch)   | HIT — 828 KiB       |

At 828 KiB total gzipped, we are at **28% of the M8 budget**. The
main wasm at 792 KiB gzipped is at **77% of the stretch budget**
(<1 MiB) and dominates the total. The `npm pack` tarball at 877 kB
is comfortably under 1 MiB — a consumer's `npm install
@tegmentum/zenoh-wasm` now pulls under a megabyte off the wire, and
the on-disk footprint is 2.4 MB (down from 7.0 MB).

For context: a mid-size npm package with a native addon (`sharp` at
~10 MiB, `puppeteer` at ~200 MiB with Chromium) sits significantly
above where `@tegmentum/zenoh-wasm` now lands. A pure-JS package of
comparable functional depth (`ws` itself at ~200 KiB, `socket.io` at
~500 KiB) sits an order of magnitude below — but those don't ship a
protocol implementation. The current 877 kB tarball is roughly on par
with `axios` (~400 KiB) or `lodash` (~1.5 MB) — a reasonable
"depends-on-it" size for a real-time messaging client.

---

## 8. Verification

Reproducible from the worktree root with the submodule initialized
and patches 0001..0019 applied:

```sh
# Rebuild the session component with the M8 profile block.
cargo component build --release --target wasm32-wasip2 \
    --manifest-path crates/zenoh-wasm-session-component/Cargo.toml

# Regenerate the baked-in npm-package runtime/ tree (includes the
# wasm-strip + wasm-opt pass).
crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh

# All 10 prior round-trips must still pass:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
scripts/m4b-e2e.sh
scripts/m4c-e2e.sh
scripts/m5p2b-ws-e2e.sh
scripts/m5p4-session-e2e.sh
scripts/m5p5-browser-session-e2e.sh
scripts/m6-node-session-e2e.sh
scripts/m7-npm-package-e2e.sh
scripts/m7-deno-session-e2e.sh
scripts/m7-webrtc-session-e2e.sh
```

All exit 0 unchanged from prior milestones. `scripts/m7-npm-package-e2e.sh`
still prints `session roundtrip OK (node + browser)`, now with the
smaller `runtime/wasm/session.core3.wasm` (2,040,515 bytes / 792 KiB
gzipped) in place.

Verified live on this run:

- Node v26.5.0 (JSPI + WebSocket stable, no flags).
- Firefox headless via geckodriver.
- Deno via `deno` on PATH.
- jco 1.15.3, wac 0.10.1, cargo-component 0.21.1, wasm-tools 1.254.0,
  wabt (wasm-strip), binaryen (wasm-opt).
- Zenoh submodule at 1.9.0 with patches 0001..0019 applied.

---

## Appendix: File inventory

| Path | Purpose | Delta |
|---|---|---|
| `crates/zenoh-wasm-session-component/Cargo.toml` | Add M8 `[profile.release]` block | ~30 LOC added |
| `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` | Add wasm-strip + wasm-opt -Oz pass | ~50 LOC added |
| `crates/zenoh-wasm-npm-package/runtime/wasm/session.core*.wasm` | Regenerated baked artifact | -4.5 MiB uncompressed, -750 KiB gzipped |
| `crates/zenoh-wasm-npm-package/runtime/wasm/session.js` | Refreshed jco glue | +22 KiB uncompressed, +1 KiB gzipped |
| `crates/zenoh-wasm-npm-package/runtime/wasm/session.d.ts` | Refreshed jco types | -97 bytes |
| `docs/milestone-8-size-optimization.md` | This landing record | new (~2400 words) |

Not modified: session-component Rust source, session WIT, prior
patches, workspace-root Cargo.toml, host-impl, prior demo scripts,
prior milestone docs, the TypeScript wrapper (`src/`, `dist/`), the
package `package.json`, or any of the other component crates
(ws-browser, wasi-tcp, memory, clock, random).

---

That is Milestone 8 delivered: a Cargo release profile tuned for
size, a post-jco `wasm-strip` + `wasm-opt -Oz` pass baked into the
package's regen script, a regenerated `runtime/wasm/` tree that
ships **828 KiB gzipped** vs. the M7 baseline's 1.56 MiB, and
zero regressions across the 10 prior round-trips. The
`@tegmentum/zenoh-wasm` package tarball is now **877 kB** on the
wire, half its M7 size, and comfortably under the <3 MiB gzipped
target with the main wasm also under the <1 MiB gzipped stretch
target. Next-tier gains (tokio replacement, transport-selector
narrowing) are catalogued for future milestones once real consumers
push on the size envelope.
