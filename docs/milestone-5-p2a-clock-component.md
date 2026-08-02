---
milestone: M5-p2a-clock-component
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p1-link-wit-round-trip
followup_milestones:
  - M5-p2b-wit-split
summary: |
  WASI-passthrough `zenoh:runtime/clock` component — a `wasm32-wasip2`
  guest exports `monotonic-now` and `sleep(nanos)` that delegate to
  `wasi:clocks/monotonic-clock` via the crates.io `wasi` crate. Settles
  the multi-file same-package WIT convention (doc-comment placement)
  and confirms the passthrough pattern reused by the random component.
---
# Milestone 5 Phase 2a — WASI-passthrough `zenoh:runtime/clock`

Status: landed. Follows `docs/milestone-5-plan.md` §6 Phase 2 (the
clock-and-random-and-providers slice) and consumes the toolchain /
resource-lifetime / cargo-component gotchas already recorded in
`docs/milestone-5-p1-link-wit-round-trip.md`. All line numbers refer to
the pinned submodule commit `81c6c933b6e41d72a05f04c4442ef57717ddc72b`
(tag `1.9.0`) with patches 0001–0017 applied. No upstream patch is added
by this phase; upstream is not touched.

---

## 1. What Phase 2a proves

The plan-doc §3.2 clock interface builds cleanly as a wasm32-wasip2
component and its exported methods delegate to `wasi:clocks/monotonic-
clock` with zero-copy semantics. A native wasmtime host loads the
component, calls the exported functions through
`wasmtime::component::bindgen!`, and observes both the WIT monotonicity
contract (`c2 >= c1`) and the WIT sleep-lower-bound contract
(`monotonic-now after sleep(nanos) >= monotonic-now before + nanos`).
The host binary at
`crates/zenoh-wasm-m5p2a-clock-host/src/main.rs` prints
`clock roundtrip OK` on success.

Phase 2a's role in the milestone is stamping the second interface out of
the Phase 1 template. It settles two smaller questions:

- Multi-file WIT packages compose correctly under the Phase 1 toolchain
  (§2 below).
- The wasi crate is a workable substitute for cargo-component-generated
  WASI import bindings when the guest just needs a handful of host calls
  (§3 below).

## 2. WIT shape (as shipped, vs plan-doc §3.2)

`wit/clock.wit` sits next to `wit/zenoh-runtime.wit` in the same
`zenoh:runtime@0.1.0` package. Contents match the plan-doc §3.2 sketch
except for two cosmetic changes:

- **Parameter renamed** `duration-ns` → `nanos`. Shorter and matches the
  identifier `wasi:clocks/monotonic-clock` uses for the same quantity
  (`duration = u64`, measured in nanoseconds). No semantic difference.
- **A `world clock-component`** wraps the `clock` interface as an export.
  Same shape the plan-doc §3.2 assumes but doesn't spell out; needed
  because cargo-component's `[package.metadata.component.target]` selects
  by world name.

Both `now` and `sleep` keep their `u64` shape (nanoseconds, monotonic
reference, impl-defined zero point) as the plan-doc spec'd.

### Multi-file WIT parsing (the gotcha)

`wasm-tools 1.254.0` treats a `//`-comment block preceding a `package`
declaration as a doc comment on that package. When two files in the same
directory both attach doc comments to the same package, parsing fails
with `found doc comments on multiple 'package' items`. First attempt at
`wit/clock.wit` reproduced the failure; moving the header comment to
*after* the `package …;` line let both files coexist and kept Phase 1's
`wit/zenoh-runtime.wit` untouched. Recorded in the file's own header so
future component-crate authors trip over it in code, not in review.

## 3. WASI passthrough approach

`crates/zenoh-runtime-clock-component/src/lib.rs`:

```rust
impl Guest for Component {
    fn monotonic_now() -> u64 {
        wasi::clocks::monotonic_clock::now()
    }
    fn sleep(nanos: u64) {
        wasi::clocks::monotonic_clock::subscribe_duration(nanos).block();
    }
}
```

The parent brief documented two options: (a) declare `import
wasi:clocks/monotonic-clock@0.2.x` in the world and let cargo-component
generate bindings, or (b) use the crates.io `wasi` crate directly. Went
with (b) because it mirrors Phase 1's convention (Rust `std` pulls in
`wasi:cli/io/filesystem` incidentally; nothing in the WIT world declares
those). Cross-component consistency in Phase 3's `wac plug` is worth one
Cargo dep.

`wasi = "0.13"` was picked over `0.14` deliberately: 0.14.7 declares
`rust-version = 1.82.0`, above the workspace-advertised MSRV of 1.75.0.
0.13.3 has no MSRV constraint and targets `wasi:*@0.2.2`, which is
ABI-compatible with the wasmtime-47 host's supported 0.2.x range. The
built component's WIT reports imports at `wasi:*@0.2.3` (wit-bindgen-rt
0.44 normalises version tags during the `wasm-tools component new`
promotion), and the wasmtime host accepts those without complaint.

No async-to-sync bridge is needed: unlike Phase 1's `MemoryLink`, which
called `futures_executor::block_on` around `async_channel` futures,
`subscribe_duration + Pollable::block` is a fully synchronous WASI 0.2
idiom. `futures-executor` is not a dep of this crate.

## 4. Host round-trip result

`crates/zenoh-wasm-m5p2a-clock-host/src/main.rs` reuses the Phase 1
`HostState` + `wasmtime_wasi::p2::add_to_linker_sync` pattern and probes
three invariants:

1. **Monotonicity.** Two back-to-back `monotonic-now` calls satisfy
   `t1 >= t0`.
2. **Sleep lower bound.** `monotonic-now` before / after `sleep(1_000_000)`
   satisfies `after - before >= 1_000_000` (ns). Cross-check: host
   `Instant::elapsed` also satisfies `>= 1 ms` — the guest can't
   fabricate a monotonic reading that outruns the host.
3. **Zero-sleep edge case.** `sleep(0)` returns in under 100 ms. Loose
   bound; the point is that the component doesn't hang or trap when
   given a zero duration.

Actual output on the current toolchain:

```
[host] monotonicity OK (back-to-back reads: t0=456208 ns, t1=468125 ns, delta=11917 ns)
[host] sleep(1 ms) OK — guest clock advanced by 1623083 ns, host wall clock advanced by 1.624291ms
[host] sleep(0) OK (elapsed 4.167µs)
clock roundtrip OK
```

Delta between guest and host wall-clock elapsed (~1 µs) is scheduler
noise; both are well above the 1 ms threshold.

## 5. What surprised me

Little. The WIT-parser doc-comment collision on multi-file packages
(§2 above) was the one thing not spelled out in the Phase 1 record. The
wasi 0.13 vs 0.14 MSRV split was worth pausing on — wasi 0.14 is the
latest but its 1.82 MSRV would break the workspace's advertised 1.75
without contributing anything (WASI 0.2 shape is stable across 0.2.2 →
0.2.7). Everything else — cargo-component target-dir naming
(`wasm32-wasip1` even though the artifact is wasip2), wasmtime
`bindgen!` world-selection, `add_to_linker_sync` covering the whole WASI
0.2 host set — followed the Phase 1 template one-for-one, as the parent
brief predicted.

## 6. What's ready for Phase 2a-random and Phase 2a-wasi-tcp

The pattern established here — same-package WIT alongside
`wit/zenoh-runtime.wit`, same standalone-workspace component crate
layout, same host-shape round-trip — is directly reusable:

- **`interface random`** (plan-doc §3.3) is Phase 2a-random's job:
  `wit/random.wit`, a `crates/zenoh-runtime-random-component/` crate,
  delegate `fill(len)` to `wasi::random::random::get_random_bytes(len)`.
  One dep, one function, one WIT variant for `RandomError`.
- **`zenoh-link-wasi-tcp.wasm`** (plan-doc Phase 2b) reuses Phase 1's
  `zenoh-wasm-link-component` scaffolding but swaps the delegate from
  `MemoryLink` to `WasiTcpLink`. It'll add `wasi:sockets/tcp` +
  `wasi:sockets/instance-network` imports and implement `connect` for
  real; the memory-only `create-pair` interface function returns
  `link-error::other` there.

Neither adds new WIT-parser surprises; the "header comment after
package" convention is the one file-level rule to keep applying.

## 7. Open questions deferred to Phase 3+

1. **Do we want to declare `wasi:clocks` imports in the WIT world?**
   Currently the world exports `clock` only and the WASI import comes in
   through the `wasi` crate. Declaring it explicitly (`import
   wasi:clocks/monotonic-clock@0.2.x` in the world) would make the
   dependency visible to `wac plug` at composition time and to anyone
   reading the WIT. Trade-off: cargo-component then needs the WASI wits
   fetched to `wit/deps/`, or the registry-fetch pathway configured. Fine
   for Phase 2/3; not urgent for Phase 2a.
2. **Should `sleep` accept a `duration` type alias?** Same as the plan-doc
   §9 open question about `Duration` — `u64` is on the wire regardless,
   but a `type nanos-duration = u64;` in a shared type interface would
   make the WIT self-documenting once we have multiple functions that
   take nanosecond quantities. Revisit when the second such function
   lands.
