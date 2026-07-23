# Architecture

This document is the deep-dive companion to the diagram in the
[top-level README](../README.md#the-sandwich). It answers the four
first-order questions:

1. Why not a Java-native WASI 0.2?
2. Why not a fully-Rust WASI 0.2 (Wasmtime-style)?
3. What is the shape of `wasip2:host/primitives`, and why *that*
   shape?
4. What is the runtime chain, from a `wasi:clocks/monotonic-clock@0.2`
   call inside an application, down to a JVM `System.nanoTime()`
   invocation and back?

## Design principles

The whole project is a straight port of the WasmCM discipline from
CM-in-guest-Wasm to WASI-in-guest-Wasm.

- **Semantics belong in Wasm.** Every operation that can be derived
  from a smaller operation is derived in Wasm, not in the host. The
  host is a leaf-op provider.
- **Handles are opaque numbers.** The guest never sees a host object;
  it holds an integer id that the host owns. Descriptors, streams,
  and preopens are all opaque ids.
- **Every leaf has one host answer.** There are no WASI-shaped
  branches inside the host. Errors are a flat `host-error` variant;
  the guest lifts them into wasi:filesystem/error-code etc.

If a new primitive is proposed and (a) it introduces a WASI concept
below the boundary or (b) it can be derived from operations already
present, it does not belong in `wit/host-primitives.wit`.

## Why not Java-native WASI 0.2?

A full Java-native WASI implementation would:

- Re-implement wasi:filesystem, wasi:io, wasi:sockets, wasi:clocks,
  wasi:random, wasi:cli semantics in Java from the spec, including
  every wire-format detail (descriptor rights, stream backpressure,
  poll semantics, `MonotonicClock.since`, error-code taxonomy).
- Live inside Endive's project or a satellite JVM project, meaning
  every WASI-spec change is a Java code change.
- Duplicate whatever an equivalent Wasmtime/wasi-common/wasi-preview2
  implementation already does correctly.
- Not benefit any other core-Wasm engine.

The WasmCM ADR-001 rejection reasoning applies here almost verbatim.
Doing WASI as portable Wasm above a small primitive interface means
*one* implementation of WASI semantics is shared across every core
engine that ever ships a `wasip2:host/primitives` shim. Correctness
bugs are fixed in one place; every engine benefits.

## Why not fully-Rust WASI 0.2 (Wasmtime-style)?

Wasmtime's wasi-common ultimately calls `libstd::fs::File::read`,
`std::time::Instant::now`, `libc::getenv`, `openat(2)`, `read(2)`,
and so on. Those calls have to *bottom out* somewhere with real host
capability. In Wasmtime that "somewhere" is the operating system,
via Rust's std or the tokio runtime.

In wasi-p2-rs, the "somewhere" is not the OS — it's the JVM. The
Rust crates run *inside* Endive as guest Wasm. They have no
filesystem, no clock, no process. `libstd::fs::File::read` on
`wasm32-unknown-unknown` links to nothing that can do I/O.

So the sandwich exists because both endpoints are non-negotiable:

- The application is unmodified `wasip2` Rust/C/Zig code that
  imports `wasi:filesystem`. It has no idea it's running on the JVM.
- The bottom of the stack is Java, because Endive is Java and
  Endive's promise is "no native dependencies or JNI."

The Rust crates in the middle bridge the two. They cannot bottom out
in the OS (because there isn't one from their perspective) and they
cannot bottom out in a Rust host runtime (because there isn't one
either) — so they bottom out in the JVM via a narrow WIT.

## The shape of `wasip2:host/primitives`

See [`wit/host-primitives.wit`](../wit/host-primitives.wit) for the
authoritative definition. The design rules:

- **One error variant, flat.** `host-error` has `not-found`,
  `permission-denied`, `invalid-argument`, `io(string)`,
  `other(string)`. WASI-shaped errors (e.g. `errno::badf`) are the
  guest's job.
- **Bytes, not streams.** The host exposes leaf read/write on stdin,
  stdout, stderr, and descriptors. All stream / pollable / poll-list
  behaviour is a guest construction on top.
- **Indexed accessors, not lists.** For environment and args, the
  guest queries a count and then indexed items. This avoids
  round-tripping a `list<string>` through the CM canonical ABI on
  every wasi:cli/environment call, which for many implementations
  would allocate on the guest heap once per query.
- **Ns everywhere for time.** No `datetime` records, no separate
  seconds+nanos. The guest builds those on top when a WIT type
  demands it.
- **Cryptographic randomness only.** `wasi:random/insecure` and
  `wasi:random/insecure-seed` are derived by the guest from a
  PRNG-seeded stream, so the host has one thing to answer for.
- **Preopens as opaque ids.** The host exposes a count + names; the
  guest hands the id back into `fs-open` unchanged.

The result is ~30 operations. The exact number will move as the
`wasi:filesystem`, `wasi:io`, and `wasi:sockets` implementations
land; the target is "as few as I can get away with, no fewer."

## Runtime chain (worked example: `wasi:clocks/monotonic-clock@0.2`)

An application component calls `wasi:clocks/monotonic-clock.now()`.
Its `.now()` import was linked against the export of the same name in
`wasi-p2-clocks`. That crate's implementation reads:

```rust
// wasi-p2-clocks
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_now() -> u64 {
    // safety: host-primitives leaf, safe to call from any guest code
    unsafe { wasi_p2_common::host_primitives::clock_monotonic_now_ns() }
}
```

`host_primitives::clock_monotonic_now_ns` is an `extern "C"` import
from the module `wasip2_host`, i.e. a core-Wasm import declared in the
compiled `.wasm` as `(import "wasip2_host" "clock_monotonic_now_ns"
(func ... (result i64)))`.

On the JVM side, `WasiP2EndiveShim` walks the module's import section,
sees `wasip2_host.clock_monotonic_now_ns`, and binds it to a lambda
that calls `hostPrimitives.clockMonotonicNowNs()`. The Endive
`ImportFunction` is registered, the module is instantiated, and every
call from the guest is a straight `long -> long` bounce through the
Endive core-Wasm interpreter into `System.nanoTime()` and back.

Return path:

```
Guest wasi:clocks/monotonic-clock.now()
  -> wasi-p2-clocks::wasi_clocks_monotonic_now         (Rust guest Wasm)
  -> extern "C" clock_monotonic_now_ns                 (host-primitives import)
  -> Endive interpreter's import trampoline            (JVM)
  -> WasiP2EndiveShim lambda                           (JVM)
  -> JvmHostPrimitives.clockMonotonicNowNs()           (JVM)
  -> System.nanoTime()                                 (JVM)
  <- u64 nanos                                         (all the way back)
```

The shape proof is `WasiP2ClocksSmokeTest` in `adapters/endive`: load
`wasi_p2_clocks.wasm`, register the shim, call the exported
`wasi_clocks_monotonic_now` twice, assert strict monotonicity.

Everything else in this repository is a bigger version of that
example.

## Two build outputs: bare cores + real components

The runtime chain above uses `wasi_p2_clocks.wasm` — a *bare core
Wasm module* whose imports/exports are raw `#[no_mangle] extern "C"`
functions in a synthetic `wasip2_host` module. That is the shape the
Endive shim binds against. It is not a valid Component Model
component and will not satisfy `import wasi:clocks/monotonic-clock@0.2.x`
in a downstream application component.

To close that gap the workspace now also builds *real* Component
Model components:

- `crates/wasi-p2-cli-cm/` — cdylib whose wit-bindgen-generated
  world exports `wasi:cli/environment@0.2.3` +
  `wasi:cli/exit@0.2.3` and imports `wasip2:host/primitives@0.1.0`.
- `crates/wasi-p2-clocks-cm/` — same shape for
  `wasi:clocks/monotonic-clock@0.2.3` + `wasi:clocks/wall-clock@0.2.3`.
- `crates/wasi-p2-random-cm/` — same shape for
  `wasi:random/random@0.2.3`.

Each `-cm` crate is compiled to a wasm core module and then wrapped
by `wasm-tools component new`, landing under `dist/`:

```
dist/
  wasi_p2_cli.component.wasm       (~22 KB)
  wasi_p2_clocks.component.wasm    (~19 KB)
  wasi_p2_random.component.wasm    (~19 KB)
```

Both artifact families are produced by `just build-wasm`: the bare
cores land under `target/wasm32-unknown-unknown/release/*.wasm`,
the components under `dist/*.component.wasm`. The former backs the
Endive shape-proof end-to-end sandwich; the latter is what a
downstream `wasmcm-runtime` / wasmtime / `wasm-tools compose`
pipeline links against.

### Interop-shape workaround: subscribe-* traps

`wasi:clocks/monotonic-clock` includes
`subscribe-instant` / `subscribe-duration`, which return a
`wasi:io/poll.pollable`. Constructing an imported resource requires
a runtime that can lower a poll handle, and the JVM sandwich does
not yet supply one. `wasi-p2-clocks-cm` therefore implements both
methods as `unimplemented!()` — a downstream caller that touches
`now()` / `resolution()` (the operations any wall-clock or timing
code actually reaches for) works end-to-end; a caller that touches
subscribe-* traps with a clear message. When a pollable runtime
lands on the JVM side, only those two bodies change.

`wasi-p2-cli-cm` similarly implements only `environment` + `exit`;
`stdin` / `stdout` / `stderr` / `terminal-*` require
`wasi:io/streams` and land alongside the future
`wasi-p2-io-cm` crate.

## Adding a new WASI interface

The steps mirror ADR-002:

1. Add the upstream WIT under `wit/wasi/<iface>/`.
2. Create `crates/wasi-p2-<iface>/`; its exports satisfy the WIT
   via `#[no_mangle] extern "C"` bounces for the Endive shape-proof.
3. Add a sibling `crates/wasi-p2-<iface>-cm/` that uses
   `wit_bindgen::generate!` to export the real
   `wasi:<iface>/*@0.2.x` interfaces. Delegate every impl body to
   the same host primitives. Run `wasm-tools component new` on the
   built cdylib.
4. In the crate's implementation, prefer to derive everything you
   can from what is already in `wit/host-primitives.wit`.
5. Only if that fails, extend `wit/host-primitives.wit` — and only
   with a leaf operation. Rebuild the Endive shim once.

If step 5 keeps needing to be taken, the primitive is drifting.
