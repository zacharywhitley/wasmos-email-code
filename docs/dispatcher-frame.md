# Dispatcher Frame Layout

Freezes the byte-level contract used when the host adapter invokes a
guest-defined function import via WasmCM's callback-dispatch pattern.

- Referenced by:
  [ADR-002 §The dispatcher pattern](decisions/ADR-002-core-engine-boundary.md),
  [`phase-0/03-host-abi.md`](phase-0/03-host-abi.md).
- Version: **v1**. Any change is a breaking change.

## Background

Function imports created via `core-engine.extern-binding::func` do not
carry host-defined bodies. Instead:

- The guest CM runtime exports one dispatcher (three functions,
  described below).
- Each binding carries a `callback-id: u64` that the guest itself
  assigned when planning instantiation.
- When the core module invokes such an import, the host adapter
  marshals arguments into guest memory using the layout defined here,
  calls the dispatcher, and marshals results back.

The dispatcher pattern lets WasmCM keep the host free of per-import
Java / native code and lets import bodies live where the CM runtime
already lives (in guest Wasm). See ADR-002 for the higher-level
argument. This document freezes the wire format.

## Required guest exports

The guest CM runtime module exports exactly these three functions.
Names are fixed. Signatures use core-Wasm value types only.

```wit
// (all live on the same core memory named "memory")

// Allocate `size` bytes of dispatch scratch, aligned to `align` (power
// of two, max 16). Returns a pointer into the guest's linear memory
// that is valid until a matching `wasmcm_free` for the same (ptr, size).
// Allocations MUST nest LIFO across a single logical import invocation
// (arg buffer freed after result buffer, etc). The guest may implement
// this as a stack bump allocator.
wasmcm_alloc: func(size: u32, align: u32) -> ptr: u32

// Free a scratch region previously returned by wasmcm_alloc.
wasmcm_free:  func(ptr: u32, size: u32)

// Invoke the callback whose id was assigned at binding time.
// arg_ptr points to an argument frame laid out per §Layout below,
// sized according to the callback's registered core-Wasm signature.
// Returns a pointer to a result frame allocated by the guest (via
// wasmcm_alloc internally) and laid out identically.
// The result buffer's size is (result_size(sig), result_align(sig))
// and must be freed by the caller (see §Invocation sequence).
wasmcm_dispatch: func(callback_id: u64, arg_ptr: u32) -> result_ptr: u32
```

The dispatcher itself, and any host->guest crossing it triggers, may
re-enter `wasmcm_alloc` / `wasmcm_free` / `wasmcm_dispatch` recursively.
The stack invariant is: allocations from one invocation are freed
before that invocation returns.

## Invocation sequence

The host adapter, given `(callback_id, args: list<value>, sig)`:

```
1. arg_size, arg_align = frame_size(sig.params), frame_align(sig.params)
2. arg_ptr = wasmcm_alloc(arg_size, arg_align)
3. write_frame(arg_ptr, sig.params, args)                 // memory-write
4. result_ptr = wasmcm_dispatch(callback_id, arg_ptr)
5. results = read_frame(result_ptr, sig.results)          // memory-read
6. wasmcm_free(result_ptr, frame_size(sig.results))
7. wasmcm_free(arg_ptr, arg_size)
```

Steps 6 and 7 MUST occur in LIFO order relative to allocations.

If `sig.results` is empty, `result_ptr` is undefined and MUST NOT be
freed. If `sig.params` is empty, `arg_size == 0` — implementations MAY
skip alloc / free of the empty arg frame (pass `arg_ptr = 0`).

If the dispatcher traps, the adapter surfaces the trap through
`core-engine.error::trap(...)` as it would for any other core call,
after attempting to free the arg buffer (best-effort — a trapped
instance may be unusable for further calls, in which case free is a
no-op from the adapter's perspective).

## Layout

Values are laid out consecutively in the order they appear in the
signature. Each value is written / read at an offset that is a
multiple of its **natural alignment** (see table). The frame's total
size is the offset just past the last value, rounded up to the frame's
alignment. The frame's alignment is the maximum of any single value's
alignment, or 1 if empty.

Byte order is **little-endian** throughout (matches Wasm memory).

### Per-type layout

| val-type | bytes | alignment | encoding |
|---|---:|---:|---|
| `i32` | 4 | 4 | signed two's-complement, little-endian |
| `i64` | 8 | 8 | signed two's-complement, little-endian |
| `f32` | 4 | 4 | IEEE-754 binary32, little-endian |
| `f64` | 8 | 8 | IEEE-754 binary64, little-endian |
| `v128` | 16 | 16 | 16 bytes verbatim (as delivered by the engine) |
| `funcref` | 8 | 8 | opaque host handle id as `u64`; `0` = null |
| `externref` | 8 | 8 | opaque host slot id as `u64`; `0` = null |

Notes:

- **funcref / externref handles.** These are integer ids assigned by
  the host adapter for the duration of a single dispatch. They index
  a per-adapter table whose lifetime is bounded by the dispatch call
  (host may reclaim the slot immediately after `wasmcm_dispatch`
  returns). Zero is reserved for null and never assigned. The guest
  MUST NOT retain a non-null id past the return of the dispatcher.
- **NaN payloads.** The dispatcher is a transport layer; NaN
  canonicalization is a canonical-ABI concern and is applied
  inside the guest, not here. Bits are preserved verbatim across the
  frame.
- **v128.** Delivered exactly as the engine delivered them to the
  host; endianness of internal lane packing is engine-defined and
  not reinterpreted by the frame.
- **Signed integers (`i32`/`i64`).** Bit-pattern only; the frame does
  not distinguish signed from unsigned. Interpretation is a canon-ABI
  concern.

### `frame_size` / `frame_align` (reference algorithm)

```
def frame_align(types):
    return max((align_of(t) for t in types), default=1)

def frame_size(types):
    off = 0
    for t in types:
        off = align_up(off, align_of(t))
        off += size_of(t)
    return align_up(off, frame_align(types))

def align_up(x, a):
    return (x + a - 1) & ~(a - 1)
```

Both host adapter and guest CM runtime implement this identically.
Divergence is a wire-format bug.

### Examples

| signature | layout | frame size |
|---|---|---:|
| `()` | (empty) | 0 |
| `(i32)` | `[0..4)` `i32` | 4 |
| `(i32 i32)` | `[0..4)` `i32`, `[4..8)` `i32` | 8 |
| `(i32 i64)` | `[0..4)` `i32`, `[8..16)` `i64` (padded to 8) | 16 |
| `(i32 v128)` | `[0..4)` `i32`, `[16..32)` `v128` (padded to 16) | 32 |
| `(i32 f64 i32)` | `[0..4)` `i32`, `[8..16)` `f64`, `[16..20)` `i32` (padded to 8: total 24) | 24 |
| `(externref)` | `[0..8)` `u64` | 8 |

## Reserved / future

- **Preview 3 additions.** Streams, futures, and shared-memory buffer
  transfers may want a richer transport (e.g. shared-memory hand-off
  instead of copy). Those extensions land in a sibling dispatcher-frame
  version (`v2`) with independent guest export names
  (`wasmcm_dispatch_v2`, etc.), not by mutating v1.
- **Debug context.** Attaching a debug-frame header (source location,
  span id) is a possible v1.x additive extension. When added, it goes
  in a *separate* header buffer allocated at dispatch start, not inline
  in the arg / result frame.

## Rationale for the choices

- **Signature-driven, non-self-describing.** Both sides know the
  callback's `func-type` from binding time. Tags would waste bytes on
  every call. Adapters that need to trace / log dispatch traffic can
  reconstruct types from the callback registry.
- **Natural alignment.** Matches Wasm memory access alignment;
  cheap for both sides to compute and validate.
- **LIFO scratch.** Matches guest-side stack allocation, matches
  reentrancy through canonical lower / lift, and does not require
  garbage collection of dispatch buffers.
- **Handles rather than direct refs.** Keeps the interface
  independent of `reference-types` in the underlying engine and gives
  the host adapter the freedom to reclaim slot ids at the end of
  every dispatch. `funcref` / `externref` payloads never live longer
  than a single call from the guest's perspective.
- **Three exports, not one.** A single all-in-one export
  (`dispatch_with_alloc(callback_id, argv, argc)`) would force the
  arg bytes to travel through a WIT `list<u8>`, ballooning the WIT
  side and prohibiting v128. Explicit alloc + write via
  `core-engine.memory-*` keeps memory traffic on the fast typed
  helpers.

## Non-goals

- Zero-copy transfer of large payloads. If profile results identify a
  hot dispatch path, WasmCM will replace it with a generated core-Wasm
  adapter (plan §10 Stage B / Milestone 10) rather than complicate the
  dispatcher frame.
- Interoperability with any other CM runtime. This is a WasmCM-internal
  convention. Nothing else consumes it.
