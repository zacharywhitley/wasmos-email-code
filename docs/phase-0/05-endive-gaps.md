# 05 — Endive Capabilities WasmCM Cannot Get Today

Everything Endive is *missing* from the standpoint of WasmCM. For each
gap: what it is, what WasmCM needs from it, whether we can work around
it in the adapter or must accept a v0.1 limitation, and whether it would
justify eventually asking Endive for an extension.

Nothing in this list is a blocker for the Phase 0 verdict. All eight
items are either adapter-workaroundable or acceptable as a v0.1
limitation.

---

## 1. Structured trap objects

**Missing.** Endive traps carry only a message string. Trap kinds are
distinguishable only by string matching against
`TrapException` / `WasmRuntimeException` / `WasmException` /
`WasmInterruptedException` messages. There is no PC or frame info.
References: `TrapException.java:6`; `InterpreterMachine.java:120`;
`OpcodeImpl.java:45–465`.

**What WasmCM needs.** Guest CM runtime must categorize traps as
`unreachable` / `memory-oob` / `int-div-zero` / etc. to surface useful
diagnostics to component authors.

**Workaround.** [`04-endive-mapping.md`](04-endive-mapping.md) §Trap
surfacing maintains a message → `trap-code` table inside the adapter.
Unknown messages become `trap-code::other(msg)`.

**Should we ask Endive for it?** Nice-to-have, not required. A
`TrapCode` enum (or subclasses per kind) would remove a string-match
layer from the adapter. Track as a possible upstream contribution to
Endive, not a WasmCM blocker.

## 2. Per-instance / per-store feature-flag query

**Missing.** No runtime API to ask "is threads enabled?" or to
constrain an instance to a specific proposal subset. The `WasmFeature`
enum in `wasm-tools/` is a CLI wrapper around external `wasm-tools
validate`, not a runtime toggle.

**What WasmCM needs.** `engine-capabilities()` for
`error::unsupported-feature` diagnostics when a component asks for a
core-Wasm proposal the engine lacks.

**Workaround.** The Endive adapter returns a hard-coded record derived
from the Endive README's completed-features list. Revised whenever
WasmCM is compiled against a new Endive version. Concretely, memory64
is `false`; everything else is `true`.

**Should we ask Endive for it?** Yes eventually, but not blocking. A
`Store.capabilities()` returning a record would let WasmCM be
version-agnostic across Endive releases.

## 3. `memory64`

**Missing.** Endive addresses are `int`-typed throughout;
`Memory.grow(int)` takes and returns `int`; `RUNTIME_MAX_PAGES =
32767` (`Memory.java:19`). Not listed in the README's completed-
features.

**What WasmCM needs.** For v0.1: nothing. The synchronous Component
Model MVP does not require `memory64` in canonical adapters, and no
significant real-world component depends on it today.

**Workaround.** Report `memory64: false` in `engine-capabilities`.
Reject any component whose canon opts reference a `memory64` linear
memory with a precise `error::unsupported-feature("memory64")`.

**Should we ask Endive for it?** Only when a target component demands
it. Endive's roadmap has SIMD, GC, exceptions, threads, tail-call —
`memory64` would be a discrete addition.

## 4. Deferred / two-phase instantiation

**Missing.** `Instance.Builder.build()` links imports, initializes data
/ element segments, and runs `_start` in one call
(`Instance.java:1065`). There is no separate "instantiate now, bind
imports later" call and no post-build import replacement API.

**What WasmCM needs.** Cyclic component / core-module graphs where
instance A's import references a future export of instance A itself
(or of an as-yet-uncreated peer).

**Workaround.** The dispatcher pattern
([`03-host-abi.md`](03-host-abi.md) §The dispatcher pattern) makes
this a non-issue: the callback-id is a stable integer, assigned
*before* any instantiation. The `WasmFunctionHandle` lambda closes
over a mutable reference (`AtomicReference<GuestDispatch>`) which the
adapter fills in after the dispatcher instance is built. When the core
module invokes the import for the first time, the reference is already
resolved.

**Should we ask Endive for it?** No. The dispatcher pattern is a
cleaner solution and works uniformly across engines.

## 5. Immutable-global write protection

**Missing.** `GlobalInstance.setValue(long)` does not check the
mutability flag; the host can overwrite an immutable global.

**What WasmCM needs.** WasmCM does not need this — the guest CM
runtime already knows which globals are mutable (it read the type
section itself) and would not violate it. But `global-set` on a
mistakenly-immutable global should still trap for defensiveness.

**Workaround.** The adapter reads `GlobalInstance.getMutabilityType()`
in `global-set` and returns `error::invalid("global is immutable")`
before delegating to Endive.

**Should we ask Endive for it?** Nice-to-have; the missing check is
a bug from Endive's own standpoint. Report upstream.

## 6. Native Component Model / canonical ABI / resource tables

**Missing (by design).** Confirmed by grep across `wasm/`, `runtime/`,
`compiler/`, `wasi/`, `cli/`. The one incidental hit
(`WasiPreview1Test.java:118` calling `canonical_abi_realloc`) is a
guest-export invocation, not runtime support. WASIp2 is on the
Endive roadmap as "ongoing"; a third-party prototype at
`github.com/roastedroot/endive-cm` was referenced in Endive's blog.

**What WasmCM needs.** Nothing from Endive. This is the whole point:
WasmCM implements the Component Model on top.

**Workaround.** N/A.

**Should we ask Endive for it?** Explicitly no. If Endive later ships
its own CM runtime, WasmCM continues to work independently, and users
can pick which they want. WasmCM must not silently add CM-specific
functionality to Endive.

## 7. Zero-copy memory views

**Missing.** `Memory.readBytes(int, int)` copies into a fresh `byte[]`.
No `ByteBuffer` slice is exposed on the `Memory` interface, though
`ByteBufferMemory` holds one internally.

**What WasmCM needs.** For correctness: nothing. For performance on
string / list marshalling: a zero-copy path would remove one
allocation and one array copy per memory read.

**Workaround.** Accept the cost in v0.1. In the fullness of time,
either (a) expose an optional `Memory.asByteBuffer()` upstream, or (b)
provide a Chicory/Endive-specific fast path in the adapter that
downcasts to `ByteBufferMemory` when possible.

**Should we ask Endive for it?** Yes eventually, as an optional
enhancement. Milestone 10 (generated adapters) is the natural time to
evaluate whether it matters.

## 8. Trap-time backtrace across guest → host lambda → guest re-entry

**Missing.** No stack-walking API on `Machine` / `Instance`. The
`ExecutionListener` (`Instance.Builder.withUnsafeExecutionListener`) is
per-instruction and marked experimental.

**What WasmCM needs.** For useful diagnostics on complex compositions
(component A calls into component B via WasmCM, which traps mid-canon-
lower), a stack of "who called whom" would help.

**Workaround.** The WasmCM guest runtime already tracks its own
`call-lifted-export` / `call-lowered-import` frames (they are ordinary
Wasm stack frames of the guest CM runtime itself). The guest can
produce a CM-level backtrace independently of any engine-level
backtrace. Missing engine-level backtrace is thus lower priority.

**Should we ask Endive for it?** No. Guest-side frame tracking is
cleaner because it uses CM-level names (component X's import Y) that
mean nothing to the engine.

---

## Summary

| # | Gap | v0.1 impact | Workaround | Upstream ask? |
|---:|---|---|---|---|
| 1 | Unstructured traps | none | adapter string-match table | eventually |
| 2 | No feature query API | none | adapter hardcoded record | eventually |
| 3 | No memory64 | reject affected components | precise error | when needed |
| 4 | Single-shot instantiation | none | dispatcher pattern | no |
| 5 | Immutable-global unenforced | defensive | adapter checks | yes (bug) |
| 6 | No native CM | none (by design) | N/A | explicitly no |
| 7 | No zero-copy memory | perf only | copy on read | eventually |
| 8 | No trap backtrace | minor | guest-side frames | no |

**None of the eight gaps blocks the v0.1 architecture, and none of the
five with an "eventually" or "yes" upstream ask is required for
correctness — only for polish.** WasmCM v0.1 ships against unmodified
Endive.
