# Milestone 13 — Browser-TVM Revival Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: land the second half of the ADR-0004 story — TVM as the
compiler that reaches the wasm target `ort` cannot. Fork
[`yanghaku/tvm-rt-wasm`](https://github.com/yanghaku/tvm-rt-wasm) into
[`tegmentum/tvm-rt-wasm`](https://github.com/tegmentum/tvm-rt-wasm),
bring it forward from its 2023 snapshot to TVM 0.25, wrap the CPU
Relax-VM subset as a wasm component, and prove it drives the composed
Inflect pipeline end-to-end through cognition's browser-lane
runtime-guest.

This is a plan, not the work itself. Reads on top of
[`milestone-9-plan.md`](milestone-9-plan.md) (the plan that first
declared browser TVM out of scope and identified the tvm-rt-wasm
staleness as the blocker),
[`milestone-9-completion.md`](milestone-9-completion.md) §374-377 (the
"tvm-rt-wasm last commit is still 2023-08-03" call), and
[`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) (the recorded native
comparison whose "TVM 3.88× slower" number is only interpretable once
TVM actually runs in wasm — until then, we're comparing TVM native to
ORT native and neither answers the ADR-0004 question).

Same discipline as the M4/M5/M7/M9 plans: opinionated defaults
everywhere, open questions called out for user input. This milestone
is scoped around a **port**, not a design — the design work lives in
`docs/architecture.md` Part II and the load-bearing decisions in
[`milestone-9-plan.md`](milestone-9-plan.md) §3. §2 records the
desk-research pass that updates the M9 plan's §2.4 blocker (tvm-rt-wasm
is still dead) with concrete port-scope numbers.

---

## 1. Definition of done

Milestone 13 is done when all of the following hold:

1. **Application: unchanged.** The React app (`web/src/App.jsx`,
   `web/src/main.jsx`, `web/src/runtime/speech.js`) and the WasmOS
   embedder CLI (`crates/inflect-component-wasmos-host/`) compile and
   run with zero diff attributable to M13, except the composition
   recipe under `scripts/compose-runtime.sh` gaining a
   `--provider=tvm-wasm` variant that swaps the composed-wasm's
   `host:tvm-runtime` import for the ported runtime component instead
   of the host-provided one.
2. **`wit/inference.wit`: unchanged.** Byte-identical to M5. The
   ported runtime satisfies the same `host:tvm-runtime` shape the
   native host provides today — the composed provider doesn't know
   the difference.
3. **`wit/deps/host-tvm-runtime/`: unchanged.** The port targets the
   existing WIT, doesn't reshape it. If a mismatch surfaces, the
   milestone stops and either widens the WIT deliberately (in a
   separate commit) or narrows the runtime port to accommodate.
4. **New crate `crates/tvm-runtime-component/`** (name subject to
   §3.3) — a `wasm32-wasip1` component wrapping the ported C runtime
   as a `cdylib`. Exports the `host:tvm-runtime@0.1.0` interface.
5. **Fork established**: [`tegmentum/tvm-rt-wasm`](https://github.com/tegmentum/tvm-rt-wasm)
   forked (done — see §3.1). Repo carries the port; cognition
   consumes it as a `git`/`file:` dep during development and pins a
   commit for milestone lock-in.
6. **Correctness: perceptual equivalence within M9.7 tolerance band.**
   `inflect.composed.tvm.wasm` composed with the wasm-runtime
   variant, run through the browser-lane adopt-mode test harness
   (`web/test/runtime.test.mjs` — extended per §4.13.7), produces
   audio within `max_abs 120, RMS 3.24` against the native TVM output
   the M9.7 completion recorded. Bit-exact against native TVM would
   be nice but is not required.
7. **Perf recorded** in `docs/perf-ort-vs-tvm.md` — the table gains a
   third row (`tvm-wasm`) so the "does TVM in wasm pay off vs. ORT
   in wasm" question has a real answer. There is no ORT-in-wasm
   number to compare against because `ort` doesn't build for wasm;
   the comparison is `tvm-wasm-in-browser` vs `no-TVM-in-browser`
   (the counterfactual today).
8. **A completion doc `docs/milestone-13-completion.md`** reconciles
   plan vs. actual, records port-cost data (LoC added/dropped/patched,
   TVM ABI drift observed), and documents the maintenance story
   (§8).

**Non-goals for Milestone 13:**

- **WebGPU.** Same as M9 §1: deferred to a later WIT-design pass
  (`docs/architecture.md` Part II §6/§7/§20). The port drops
  `src/accelerators/webgpu/` wholesale (§3.7).
- **CUDA.** Same reasoning. Drops `src/accelerators/cuda/`.
- **Autotuning / MetaSchedule for the wasm target.** Native tuning
  already applies to the artifacts this milestone consumes; wasm-side
  tuning is orthogonal. M13's gate is correctness plus a single perf
  point.
- **Second workload.** Whisper/detect follow M12's shape independently
  of runtime port.
- **Upstream contributions to `apache/tvm` or `yanghaku/tvm-rt-wasm`.**
  If the ported code needs bug fixes, they land in cognition's fork.
  If reunification with upstream `yanghaku/tvm-rt-wasm` ever
  becomes practical, that's a follow-up. §8 covers the treadmill.
- **AoT Executor, Graph Executor, Relay VM.** Cognition uses Relax
  only. §3.7 drops these three backends (`src/backends/aot/`,
  `src/backends/graph/`, `src/backends/relay_vm/`).
- **`host:tvm-runtime` retirement.** The native host-side runtime
  stays as regression control, same shape as ORT provider kept after
  M9. §5 covers.
- **JSPI-related work.** The wall-27 series closed out the JSPI
  rails cognition's runtime-guest needs. M13 rides those rails, does
  not extend them.

---

## 2. Desk-research pass

M9 plan §2 spent 100 lines on TVM desk-research; that ground is still
covered — this section only records deltas since M9 that reshape M13
specifically.

### 2.1 tvm-rt-wasm current state — confirmed dead, licensing OK

Checked 2026-08-05 via `gh api repos/yanghaku/tvm-rt-wasm`:

- Last commit: `5f65881 Update deps.` at 2023-08-03T07:54:07Z.
- 13 stars, 1 fork, not archived, `default_branch: main`.
- License: Apache-2.0 (compatible with cognition; no
  contributor-agreement gate).
- Structure: 55 C/H files in `src/`, 4 in `include/`, ~1.5 MB total.
  CMake build. `.clang-format` present. Two 3rdparty submodules
  (via `.gitmodules`) — needs a look-see in 13.1.

**Consequence for the port**: cognition owns everything forward from
`5f65881`. The maintainer has been silent for 3 years across seven
TVM releases (v0.14 → v0.25 — Unity merge, Relax stabilization,
`tvm_ffi` extraction). Assume zero upstream response to PRs; treat
the fork as terminal.

### 2.2 Cognition-relevant subset

Not all 55 C files are in scope. Directory-level triage:

| Path | Keep? | Reason |
| --- | --- | --- |
| `src/core/` | ✅ all (~15 files) | Runtime primitives, module loader, device API — required substrate |
| `src/backends/relax_vm/` | ✅ all (6 files) | The VM cognition targets; VITS is Relax-compiled |
| `src/backends/graph/` | ❌ drop | Legacy Graph Executor; cognition doesn't emit this format |
| `src/backends/relay_vm/` | ❌ drop | Pre-Relax IR; cognition doesn't emit this format |
| `src/backends/aot/` | ❌ drop | Not required; Relax VM covers the M9/M13 shape |
| `src/accelerators/cuda/` | ❌ drop except `wasi_sdk/cuda_driver_stub.c` pattern | CPU only; keep the stub pattern to document how to add accelerators later |
| `src/accelerators/webgpu/` | ❌ drop | Deferred (see non-goals) |
| `include/` | ✅ all (4 files) | Public headers |

Ballpark: **~20-25 C files, 400-600 KB of code** to keep and port.
The other 30-35 files get deleted with a `NOT_IN_SCOPE.md` breadcrumb
so a future WebGPU/CUDA milestone knows where they were and why they
went.

### 2.3 TVM 0.25 C ABI drift — the load-bearing unknown

The 2023 tvm-rt-wasm code targets TVM ~v0.14. Between then and v0.25:

- **`tvm_ffi` extraction.** TVM 0.20-ish carved a new
  `tvm_ffi/c_api.h` layer out of `tvm/runtime/c_runtime_api.h`;
  `libtvm_runtime` now depends on `libtvm_ffi`. Cognition already
  handles this on the native side —
  [`crates/inflect-tvm-kernel/src/load_tvm_runtime.rs`](../crates/inflect-tvm-kernel/src/load_tvm_runtime.rs)
  loads `libtvm_ffi` first so `libtvm_runtime`'s `@rpath` reference
  resolves (see `milestone-9-completion.md` §389-396). The port has
  to consume the same split at the C-header level.
- **PackedFunc calling convention.** TVM's `TVMValue` union and
  argument-typecode enum have grown fields (bfloat16, new device
  types). Existing tvm-rt-wasm code reading these needs a header refresh.
- **DLPack version.** DLPack has evolved (v0.7 → v1.0). Both fields
  gain (`byte_offset`, versioned struct headers) and shape/stride
  interpretation subtleties.
- **Relax VM bytecode format.** Cognition emits Relax VM executables
  via `crates/inflect-tvm-kernel/scripts/tvm_compile.py`. The
  serialized format's opcode set and intrinsic registrations have
  moved. `src/backends/relax_vm/relax_executable.h` and
  `relax_vm_runner.c` in tvm-rt-wasm are the load-bearing files
  here — expect this to be the highest-drift port work.

**Reconnaissance path in 13.1**: diff current TVM 0.25's
`include/tvm/runtime/c_runtime_api.h` and `include/tvm/ffi/*.h`
against the versions the 2023 code was built against. If the diff is
mostly-additive (new APIs, old ones stable), the port is mechanical.
If the diff is renames/removals in load-bearing structs, the port is
partial-rewrite. Binary answer, few hours to obtain.

### 2.4 Relax VM bytecode: cognition's ground truth

Cognition emits Relax VM executables today via
`crates/inflect-tvm-kernel/scripts/tvm_compile.py`. The output shape
is the *definitive* target for the port — if the ported runtime
consumes cognition's own compiled artifacts, correctness is
demonstrated at 13.3 without external oracle work. The M9.7 baseline
already records the audio these artifacts produce (native TVM path);
that MD5 is M13's tolerance-band target.

### 2.5 wasi-sdk build viability

tvm-rt-wasm already built with `USE_WASI_SDK=ON` in 2023, targeting
`wasm32-wasi`. Cognition targets `wasm32-wasip1` (WASI Preview 1
components) which is the same ISA + slightly different WASI shim —
compatible in practice. `wasi-sdk` has been stable across the same
period tvm-rt-wasm has been dormant; the build machinery on the
tvm-rt-wasm side should still work with a modern wasi-sdk (26.x as
of 2026). Low-risk.

### 2.6 Component-model integration

The ported runtime is C, compiled to `wasm32-wasip1` as a static
library. Component-wrapping means: a thin `cdylib` Rust crate
(`tvm-runtime-component`) links the C library, exports the
`host:tvm-runtime@0.1.0` interface (`session::load`, `session::run`,
etc.), and gets built with `cargo component build --release`.

Cognition already knows this shape — see
[`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/)
for the WIT-provider pattern and
[`crates/phonemizer-provider-piper/`](../crates/phonemizer-provider-piper/)
for the "C-library-linked-into-wasm-component" pattern (which is
exactly what M13 does, minus the phonemizer's espeak-ng vendor bulge).

---

## 3. Load-bearing decisions

Same shape as M9 §3: alternatives called out, chosen with rationale,
deferrals named.

### 3.1 Fork location: `tegmentum/tvm-rt-wasm` (done)

Forked 2026-08-05 via `gh repo fork yanghaku/tvm-rt-wasm --org tegmentum`.
URL: `https://github.com/tegmentum/tvm-rt-wasm`. Apache-2.0 preserved.

**Alternatives:**

| Option | Pro | Con |
| --- | --- | --- |
| **Org fork (chosen).** | Public, discoverable, cleanly-attributed. Other tegmentum consumers can adopt independently. | Public — port-in-progress state is visible. |
| Personal fork (`zacharywhitley/`) | Simpler ownership | Ties the project's runtime dep to a personal account. |
| Vendored into cognition | No cross-repo dep | Loses the "second consumer someday" story; heavy churn in cognition history. |

Org fork is the natural choice — the runtime is meaningfully a
tegmentum-lane artifact, not a cognition-internal utility.

### 3.2 Consume the fork as a submodule or path-dep, not a Rust crate

Options for cognition consuming the fork during development:

| Option | Pro | Con |
| --- | --- | --- |
| **`git submodule` at `crates/tvm-runtime-component/vendor/tvm-rt-wasm/` (recommended).** | Version-pinned. Cognition's `build.rs` invokes the C build. Standard pattern already used for other vendored C dep — see `crates/phonemizer-provider-piper/vendor/`. | Submodule ergonomics (init, update) add a wrinkle to fresh clones. |
| Publish a Rust wrapper crate | Cleaner Cargo story | Premature; churn during port doesn't want a release cadence. |
| `git` dep in Cargo.toml | Simpler than submodule | `build.rs` needs a checkout somewhere anyway. |
| Sibling checkout convention (`~/git/tegmentum/tvm-rt-wasm`) | Fastest iteration | Fragile across machines/CI. |

Submodule is the cognition-lane match — phonemizer-provider-piper
already does this for espeak-ng.

### 3.3 New crate `crates/tvm-runtime-component/`

Sits alongside `inference-provider-tvm/` and mirrors the shape of
`phonemizer-provider-piper/`: `cdylib` component whose `build.rs`
invokes `cmake` to build the vendored C library, then Rust code
links + exports the `host:tvm-runtime@0.1.0` interface.

Layout:

```
crates/tvm-runtime-component/
├── Cargo.toml           # cargo-component metadata → world tvm-runtime
├── build.rs             # invokes cmake against vendor/tvm-rt-wasm/
├── src/lib.rs           # Rust bindings + WIT export impls
├── vendor/tvm-rt-wasm/  # git submodule → tegmentum fork, pinned commit
└── wit/                 # cargo-component's wit resolver root
```

Name candidates and tradeoffs:

- `tvm-runtime-component` (chosen) — names what it is; parallel to
  `phonemizer-provider-piper` in shape.
- `tvm-rt-wasm-component` — echoes upstream, hides the port work.
- `inference-runtime-tvm` — parallel to `inference-provider-tvm`
  but confusingly close in name.

### 3.4 Which execution model: Relax VM only

Cognition emits Relax VM executables. Porting Graph Executor / Relay
VM / AoT would triple the surface area for no cognition benefit.
Ports are terminal (§2.1) — every backend kept is a maintenance
line-item forever.

**Alternatives:**

| Option | Pro | Con |
| --- | --- | --- |
| **Relax VM only (chosen).** | Matches cognition's compile output. Minimal port surface. | Any future workload compiled to Graph Executor requires re-porting. |
| Relax + AoT | Bigger perf ceiling if AoT lands | AoT is not on cognition's roadmap; speculative work. |
| Full backend set | Retains all upstream capability | 3× surface area, 3× TVM-ABI-drift exposure. |

Recorded in the completion doc so a future Graph-Executor need is
scoped correctly.

### 3.5 CPU only

WebGPU and CUDA drop wholesale (§2.2). Cognition's browser-lane
target is CPU today; the wall-27 series didn't touch WebGPU rails
and adding WebGPU here would compound the port with a compute-WIT
design that Part II §6/§7/§20 explicitly defers.

### 3.6 Provider location: composed into `inflect.composed.tvm.wasm`

The whole point of M13. The wasm-side provider
(`inference-provider-tvm.wasm`) currently imports
`host:tvm-runtime@0.1.0` — cognition satisfies that import
host-side (native TVM linked via `inflect-tvm-kernel`). M13 adds a
second satisfaction path: satisfy the import from a wasm component
in the composition.

`scripts/compose-runtime.sh` gains a `--tvm-runtime={host,wasm}` flag
(or two script variants — decide during execution). The wasm path
invokes `wac plug` to satisfy `host:tvm-runtime` from
`tvm_runtime_component.wasm`; the host path leaves the import
open, same as today.

Both variants coexist. The host path retains the M9 regression
control; the wasm path is the ADR-0004 story.

### 3.7 Deferred wholesale

Written down here so the completion doc has explicit "not-in-scope"
audit trail:

- **Graph Executor** (`src/backends/graph/`). Cognition emits Relax.
- **Relay VM** (`src/backends/relay_vm/`). Pre-Relax IR.
- **AoT Executor** (`src/backends/aot/`). Not required for the M13 gate.
- **CUDA** (`src/accelerators/cuda/*` except the wasi_sdk stub pattern).
- **WebGPU** (`src/accelerators/webgpu/*`).
- **JS glue** (`js/`). Cognition drives via wasm-component imports,
  not via tvm-rt-wasm's JS API.
- **Examples** (`examples/`). Documentation-only; can revisit if a
  minimal cognition-side example helps future contributors.

Everything above gets removed in 13.1, with a top-level
`docs/PORT_DELETIONS.md` in the fork recording what was cut and why.

### 3.8 Reunification with `yanghaku/tvm-rt-wasm` is out of scope

The fork is terminal for M13. If yanghaku ever revives the project,
reconciling the forks becomes a follow-up — but the M13 baseline
assumes zero upstream response. No PRs sent to
`yanghaku/tvm-rt-wasm` during M13.

---

## 4. Sub-task breakdown

Nine sub-tasks + a completion doc. Numbers are order, not parallel —
13.1 blocks 13.2 blocks 13.3+.

**Status (post-execution — filled in by the completion doc):**

| # | Status | Notes |
| --- | --- | --- |
| 13.1a | ✅ landed | Spike: drop-list deletions + wasi-sdk build against vendored TVM 0.12 headers. `libtvm-rt-core.a` + `libtvm-rt-backend-relax-vm.a` produced. Revealed structural (not mechanical) ABI drift — 13.1 §8-first-bullet gate fired. Fork branch: `port/tvm-0.25`. |
| 13.1b | ✅ landed | TVM 0.25 headers copied into `3rdparty/tvm/include/` (path (b) — apache/tvm submodule was 1 GB); DLPack bumped v0.7 → v1.3. Catalog at `docs/PORT_TVM_0_25_ERROR_CATALOG.md` on `port/tvm-0.25`. Surprise finding: most TVM 0.25 runtime headers are now C++-only — the C-consumable surface shrunk to `tvm/ffi/c_api.h` + `tvm/runtime/c_backend_api.h`. Bytecode format still stable. Commits `6228e25` + `322780e`. |
| 13.1c-foundation | ✅ landed | Compat header `src/core/tvm_compat.h` + `c_runtime_api.c` bridge + module/device layers. ~180 LoC touched (vs catalog's 640 est — compat shim absorbed most drift). `libtvm-rt-core.a` = 42,486 B. Commits `8077aa3`, `efbb786`, `6907257`, `b81e201`. |
| 13.1c-backend | ✅ landed | `vm_builtin.c` rewritten to `TVMFFISafeCallType` 4-arg; `relax_vm_runner.c` dispatch bridged. ~138 LoC touched (vs catalog's 670 est). `libtvm-rt-backend-relax-vm.a` = 37,086 B. Commits `ba95600`, `701be6b`, `f7a66e0`. Both libs build cleanly under `-Wall -Wextra -Werror`. |
| 13.2 | ⚠️ scaffold landed | Toy program (`test/toy_relax.py` matmul+add), wasmtime driver, CMake integration, `.tar` bundle bridging all landed. TVMFFIEnv API bridge + `ProcessLibraryBin` envelope rewrite + system-lib symbol renames + bytecode magic V1→V2 bump. Commits `76b8f47`, `62cf828`, `cdd0967`, `d7c500c`, `582691a`. Blocker: VMExecutable section-loader parses pre-Unity layout — see 13.2b. |
| 13.2b | ✅ landed | VMExecutable section loaders rewritten for TVM 0.25 (Global + MemoryScope + Constant drift, all three). `max_abs_diff = 0.0` bit-exact against native TVM oracle for the toy matmul+add program. ~240 LoC touched. Commits `1ff46d9`, `37db522`, `af95c90`, `d7ae60e`. |
| 13.3 | ⚠️ scaffold landed, blocked | Compile pipeline (oracle + wasm-target `.tar` + kernel-stub autogen + driver + CMake) landed as 520 LoC. `.tar` produces cleanly at 3.3 MB. VM create fails at `relax.run.shape_to_tensor` not registered. Deeper finding: ~13 of `vm_builtin.c`'s 19 registered functions are `return 0;` stubs — yanghaku's 2023 code was a runtime shell with mostly-stubbed built-ins. Toy program dodged this because matmul+add lowers to TIR kernels not VM builtins. Commits `7c16a55`, `784e751`. |
| 13.3b | ⚠️ landed, correctness fails | 6 VM builtins implemented (`match_shape`, `check_tensor_info`, `shape_of`, `make_tuple`, `tuple_getitem`, `tensor_to_shape`, plus `relax.run.shape_to_tensor` registration). +337 LoC across 4 commits `cee49b0`, `39369a2`, `8feccb6`, `a691735`. Encoder runs end-to-end. But per-tensor `max_abs_diff` = 2.03/2.30/1.00 — well past the 1e-4 gate. Two suspects: (1) tensor storage uses `malloc` not `calloc` → `y_mask` reads uninitialized memory as 1s; (2) frame-expansion TIR-kernel indexing off-by-one → 4 scattered missing positions. |
| 13.3c | ✅ landed | Encoder correctness passes: `m_p_expanded=1.07e-6`, `logs_p_expanded=7.15e-7`, `y_mask=0` (bit-exact). Suspect-1 (zero-init storage) refuted as root cause but landed defensively (`af2f94a`). Suspect-2 was port bug, not TVM codegen — `RelaxVMRegType_ManagedDLTensor→kTVMFFIDLTensorPtr` tag flattening was applied indiscriminately, causing `vm.builtin.reshape` to skip refcount on ManagedDLTensor source → `alloc_storage` landed inside live buffer. Fix detects "vm.builtin." prefix and preserves tag (`67ac092`). Verify script `d407c7d`. **TVM codegen exonerated.** |
| 13.4 | ✅ landed | Decoder passes: `waveform max_abs_diff = 9.76e-07` (bit-near-exact). Zero new builtins needed (subset of encoder's). Zero tag-branching bugs — name-prefix gate holds. ConvTranspose exonerated. 5 commits `cb5f89b`, `fb218a7`, `4865d16`, `00e4dc0`, `8e00819`. Port drives both halves of VITS to bit-tolerance correctness. |
| 13.5 | ✅ landed | Submodule bumped to port HEAD `8e00819` (`e14f2b2`). `build.rs` invokes cmake for wasi-sdk build (`66d7c0a`). `src/lib.rs` dispatches to port C runtime (`e1ed1fa`). Component: 134 KB `tvm_runtime_component.wasm`, validates, exports `host:tvm-runtime/runtime@0.1.0`. `session::load` returns `InvalidModel` without kernels linked (correct — needs 13.6). `session::run` deferred pending output-shape discovery (see 13.6 findings). Scaffold-originally commit `4b8c56f`. |
| 13.6 | ✅ landed (encoder-only), 13.7 has followups | 5 phases complete. Port `GetOutputShape` added (`752d3e2` on fork). Cognition wire (`0bfd3d3`, `3ebdbe3`). Variant build script (`6ead003`) — encoder-variant wasm = 4.2 MB. `compose-runtime.sh --provider=tvm-wasm` (`f817391`) produces `inflect.composed.tvm-wasm.wasm` = 7.4 MB with `host:tvm-runtime` fully satisfied. Loads clean through runtime-guest. Two follow-ups discovered: (1) encoder.tar + decoder.tar have symbol collision on `__tvm_ffi__library_*` — current variant is encoder-only; (2) test loads pre-shim variant, needs adopt-shim. |
| 13.7 | ✅ **landed — end-to-end passes** | Dual-model solved via TVM's compile-time `system_lib_prefix` attribute (cleaner than either objcopy-rename or manual library_bin splicing). Full VITS runs end-to-end: 77,824 f32 samples, `TVM_WASM_BASELINE_MD5 = 475a8a5908995924d26d1555d9fb8e74`, ~76s wall. 3 bugs caught + fixed: whole-archive on backend lib, DLTensor stack lifetime in session::run, TVM 0.25 SmallStr get_attr workaround. Fork commit `9514b0e`. Cognition commits `583eb3c`, `08ebe1f`, `1aa5cc5`. |
| 13.7 | ⚠️ scaffold landed | `web/test/adopt-tvm-wasm.test.mjs` skeleton committed (`b7648ae`) — skip-graceful, TODO markers on placeholders. Real MD5/tolerance work lands after 13.6. |
| 13.8 | ⚠️ scaffold landed | `scripts/bench-tvm-wasm.sh` skeleton committed (`4f6acf2`) — skips when composed artifact missing. |
| 13.9 | ⏳ | |

### 13.1a — Fork triage + wasi-sdk build spike (as originally planned)

- `git submodule add https://github.com/tegmentum/tvm-rt-wasm crates/tvm-runtime-component/vendor/tvm-rt-wasm`.
- Inside the submodule, on a `port/tvm-0.25` branch:
  - Delete drop-list from §3.7 (`src/backends/{graph,relay_vm,aot}`,
    `src/accelerators/{cuda,webgpu}`, `js/`, `examples/`).
  - Record deletions in `docs/PORT_DELETIONS.md`.
  - `git submodule deinit` the two `3rdparty/` submodules and evaluate
    what they actually provide — if load-bearing, re-init; if optional
    (WebGPU-only, CUDA-only), delete the entry.
  - `cmake -DUSE_WASI_SDK=ON -B build && ninja -C build`.
    Success criterion: `libtvm_rt.wasm.a` (or equivalent — the
    upstream CMake picks the artifact name) builds without link errors.
    Compile errors from TVM ABI drift are expected and get patched.
- Deliverable: submodule at pinned commit; `libtvm_rt.wasm.a`
  reproducibly builds on the developer laptop. Binary answer on
  §2.3's "mechanical or partial-rewrite?" question.

Non-goals for 13.1a: no correctness testing; no Rust wrapper; no
component. Just does it compile.

**Outcome (post-execution)**: build passes against the port's vendored
TVM v0.12 headers at `3rdparty/tvm/include/`. Real TVM 0.25 exposure
reveals structural drift — §8-first-bullet gate fires. 13.1b + 13.1c
absorb the follow-on scope; 13.2+ resume from the original plan
afterward.

### 13.1b — TVM 0.25 header exposure + compile-error catalog

Scoping deliverable, not a fix. The 13.1a spike built against the
port's stale vendored headers; 13.1b swaps in real TVM 0.25 headers
so the compile errors surface, then catalogs them.

- Swap the vendored `3rdparty/tvm/include/` snapshot for real TVM
  0.25 headers. Preferred: add `apache/tvm` v0.25 tag and the new
  `apache/tvm-ffi` upstream repo as submodules under `3rdparty/`.
  Fallback: manual copy of the required headers into
  `3rdparty/tvm/include/` (loses provenance, gains simplicity).
- Rebuild. Expect failure. Capture every distinct compile error.
- Write `docs/PORT_TVM_0_25_ERROR_CATALOG.md` in the fork with
  per-file sections: full error, specific TVM 0.12 → 0.25 API
  mapping needed, rough LoC estimate for that file's bridge work.
- Aggregate: total distinct API changes, total LoC-to-rewrite
  estimate, dependency-ordered file list, recommendation on 13.1c
  breakdown.
- Time-box: ~90 minutes. No rewriting in 13.1b — the catalog is the
  deliverable.
- Deliverable: `docs/PORT_TVM_0_25_ERROR_CATALOG.md` on
  `port/tvm-0.25`, plus the header-swap commit.

### 13.1c-foundation — Compat header + core ABI bridge

Split per 13.1b's recommendation: too much surface area for one
agent to hold without a checkpoint. Foundation lands first;
backend depends on foundation's compat header + linkable core lib.

- **Compat header** — introduce `include/compat/tvm_value_shim.h`
  (or similar) providing:
  - `TVMValue` typedef atop `TVMFFIAny` fields for read-side back-compat.
  - Wrapper macros converting old-style `TVMPackedCFunc` bodies to
    `TVMFFISafeCallType` signatures with minimal source churn.
  - Type-code enum mapping (~10 old → 77+ new).
- **Rewrite** `src/core/tvm_runtime/c_runtime_api.c` from the deleted
  `TVMValue` union surface to the new tagged-struct `TVMFFIAny`
  taxonomy. This is the fork's facade — most files include it.
- **Bridge module/device layers** — `src/core/module/*.c`,
  `src/core/device/device_api.c` and any other core-lib consumer
  the catalog flags.
- Success criterion: `libtvm-rt-core.a` builds under wasi-sdk
  against real TVM 0.25 headers.
- Scope: ~640 LoC of rewrite across 8 files per 13.1b's catalog.

Non-goals for 13.1c-foundation: no Relax VM work; no
`vm_builtin.c` (backend); no correctness testing.

### 13.1c-backend — Relax VM built-ins + interpreter

Blocks on 13.1c-foundation. Consumes the compat header + links
against the fresh `libtvm-rt-core.a`.

- **Rewrite `vm_builtin.c`** — ~280 LoC alone. All ~20 built-in
  packed functions swap signature from `TVMBackendPackedCFunc`
  to `TVMFFISafeCallType`, with the corresponding argument-unpacking
  changes.
- **Bridge `relax_vm.c` + `relax_vm_runner.c`** — interpreter loop
  and executable-consumption. Bytecode format is stable so the
  opcode-dispatch layer should carry over; only the packed-func
  invocation shape changes.
- **Update `relax_vm_register.h`** for the new registration ABI.
- Success criterion: `libtvm-rt-backend-relax-vm.a` builds under
  wasi-sdk against real TVM 0.25 headers.
- Scope: ~670 LoC of rewrite across 7 files per 13.1b's catalog.

Non-goals for 13.1c-backend: no correctness testing (that's 13.2);
no Rust wrapper (13.5's proper implementation); no cognition-side
changes.

**Combined 13.1c gate**: both `libtvm-rt-core.a` and
`libtvm-rt-backend-relax-vm.a` build cleanly against real TVM 0.25.
13.2 unblocks.

### 13.2 — Toy Relax program correctness

- Author a minimal Relax module (e.g. `f(x) = matmul(x, W) + b`,
  fixed weights) compiled with the same `tvm_compile.py` pipeline
  cognition uses.
- Feed the compiled artifact to the built `libtvm_rt.wasm.a` via a
  wasmtime CLI driver (a throwaway C main compiled with wasi-sdk,
  linked against the runtime).
- Compare output tensor to native TVM's output on the same inputs.
- Fix ABI drift as it surfaces. Log every patch in the fork's commit
  history.
- Deliverable: `test/toy_relax.c` in the fork; wasmtime run
  reproduces native-TVM output within f32 tolerance.

Non-goals for 13.2: no cognition integration; no VITS; no component
wrapping. Just prove the runtime runs *something* correctly.

### 13.3 — VITS encoder correctness

- Point the same wasmtime driver at cognition's compiled
  `encoder.so` (or the Relax-executable equivalent — check what
  `tvm_compile.py` produces; if it's a `.so` for native, we need to
  add a `.wasm-friendly` output mode or point at the `.tar` bundle
  that's runtime-format-agnostic).
- Compare against `inflect-tvm-kernel`'s native output for the M5
  baseline input.
- Expected divergence: none up to f32 tolerance — same bytecode, same
  weights, same math. Any divergence is a runtime bug, not a
  compiler difference.
- Deliverable: encoder path verified end-to-end through the wasm
  runtime, matching native output.

### 13.4 — VITS decoder correctness

Same as 13.3 for the decoder. Decoder is dominated by
`ConvTranspose`; TVM's Relax-lowered kernel for that op is where
divergence historically appears (see M9 completion §398 —
"three sequential bugs on a graph type as common as VITS"). Any
correctness issue here is likely in TVM's lowering, not the runtime
port. If TVM 0.25's frontend is patched (cognition already carries
patches for the M9 issues) the compiled artifact should just work.

Deliverable: full encoder + decoder path through wasm runtime,
matching native tolerance-band.

### 13.5 — `crates/tvm-runtime-component/` — WIT wrapper

- New crate per §3.3 layout.
- `build.rs`: builds vendored C library via cmake, emits linker args.
- `src/lib.rs`: Rust FFI shims + implementations of
  `host:tvm-runtime@0.1.0` methods (`session::load`, `session::run`,
  etc.). Follows the shape of `inflect-tvm-kernel`'s FFI wrapping
  but produces a WIT-facing surface instead of the internal kernel API.
- `cargo component build --release` produces
  `tvm_runtime_component.wasm`. `wasm-tools objdump` confirms it
  exports the interface.
- Deliverable: `cargo test -p tvm-runtime-component` — one smoke
  test that loads the encoder and runs one inference through the
  component's exported API (using wasmtime as the test harness).

### 13.6 — Composition variant

- `scripts/compose-runtime.sh` (or a sibling `compose-runtime-tvm-wasm.sh`
  — decide during execution) invokes `wac plug` with
  `tvm_runtime_component.wasm` satisfying the `host:tvm-runtime`
  import that `inference_provider_tvm.wasm` declares.
- Output: `inflect.composed.tvm-wasm.wasm` (variant naming to be
  finalized in 13.6).
- Deliverable: composed artifact validates via `wasm-tools validate`;
  `wasm-tools component wit` shows the runtime import satisfied.

### 13.7 — Browser-lane end-to-end test

- Extend `web/test/runtime.test.mjs` with a second test case that
  loads `inflect.composed.tvm-wasm.wasm` instead of the ORT-composed
  variant. Same input sentence, same seed, same tolerance-band
  structure.
- Runs through `@tegmentum/wasmos-browser`'s runtime-guest, riding
  the JSPI rails the wall-27 series stabilized.
- Record MD5 (may diverge from native TVM's MD5 by a few last-bits
  — same reason ORT vs TVM diverges in `perf-ort-vs-tvm.md`;
  vectorization/fusion don't quite reproduce across the wasm-wasi
  boundary).
- Gate on tolerance-band from M9.7 (`max_abs 120, RMS 3.24` for
  micro; tighter for nano).
- Deliverable: `web/test/adopt-tvm-wasm.test.mjs` passing; MD5
  recorded in the test as a baseline for future regression.

### 13.8 — Perf recording

- Extend `scripts/bench-ort-vs-tvm.sh` (or add
  `scripts/bench-tvm-wasm.sh`) to run the composed variant under
  Node with `--experimental-wasm-jspi` (same as `adopt.test.mjs`).
- Add a third row to `docs/perf-ort-vs-tvm.md`'s table:
  `tvm-wasm | inference_med | wall_med | md5`.
- Framing: this is the number the ADR-0004 bet was actually about.
  `tvm-wasm` vs `ort` is not the right comparison (ORT can't run
  in wasm); `tvm-wasm` vs `nothing in wasm` is. That the number
  exists is the milestone win.

### 13.9 — Completion doc

- `docs/milestone-13-completion.md` in the same shape as
  `milestone-9-completion.md`.
- Fill in §4's status table with landing commits per sub-task.
- Cross-link from `docs/perf-ort-vs-tvm.md` §follow-ups §"wasm32-wasip1
  TVM bench" — mark that follow-up as ✅ landed with pointer to the
  completion doc.
- Cross-link from `docs/architecture.md` Part II §6/§18 (the
  tvm-rt-wasm assessment) — update to reflect the fork+port outcome.

---

## 5. Migration story: what happens to the host-side native TVM path?

**Chosen:** the host-side native TVM path (via `inflect-tvm-kernel` +
`inference-provider-tvm` satisfying `host:tvm-runtime` from the host)
stays in-tree indefinitely as regression control. The wasm-runtime
path joins as a peer.

Three reasons — same shape as M9 §5:

- **Regression control.** The M9.7 native-TVM baseline is the
  correctness oracle M13 measures against. Deleting it removes the
  ground truth.
- **Performance ceiling.** Native TVM will keep beating wasm TVM on
  the same hardware; use cases sensitive to that gap need the native
  path. The M13 wasm path unlocks the browser scenario, doesn't
  displace the native one.
- **On-going evidence.** The abstraction test is that both `host:*`
  satisfactions produce equivalent audio. Deleting either removes
  the test.

Both `scripts/compose-runtime.sh` variants ship. `wasmos-inspect`
should show which runtime a given composed artifact is wired against
— extend if needed.

---

## 6. Testing strategy

Same three-tier structure as M4/M5/M7/M9:

### Tier 1: existing tests unchanged.

Every currently-passing test — the 32-ish lib tests, host tests,
`crates/inflect-component-wasmos-host/tests/e2e.rs`,
`crates/inflect-component-wasmos-host/tests/e2e_tvm.rs`,
`web/test/runtime.test.mjs` — continues to pass unmodified. No
`wit/*.wit` changes, no changes to `crates/inflect-component/` or
`crates/inference-provider-tvm/`. If any existing test breaks, M13
plumbing has leaked into a shared code path — stop and fix.

### Tier 2: fork-side smoke tests.

- `test/toy_relax.c` in the fork (13.2): trivial matmul runs to
  correctness under wasmtime.
- `cargo test -p tvm-runtime-component` (13.5): loads encoder,
  runs one inference, expects non-error.

### Tier 3: end-to-end perceptual equivalence.

- Native-oracle path: `crates/inflect-component-wasmos-host` with
  the M9-style native TVM path. Already exists; no change.
- Wasm-runtime path: `web/test/adopt-tvm-wasm.test.mjs` (13.7) runs
  the composed artifact through Node + JSPI.
- Both paths must land within M9.7 tolerance band vs each other.
- Perf bench (13.8) is not a gate but produces the third-row data.

---

## 7. Decisions (four questions answered, one deferred)

Recommended answers ready; user override welcome before 13.1 starts.

1. **Fork location: `tegmentum/tvm-rt-wasm`.** Done. Public org fork
   preserves attribution and lets a second consumer adopt cleanly.
2. **Vendoring shape: git submodule under `crates/tvm-runtime-component/vendor/`.**
   Matches the phonemizer-provider-piper pattern.
3. **Execution model: Relax VM only.** Matches cognition's compile
   output; minimizes port surface.
4. **Composition variant: parallel to the host-runtime variant, not
   replacement.** Both `.composed.tvm.wasm` variants ship.

**Deferred**: whether to eventually publish `tvm-runtime-component` as
a standalone Rust crate for other tegmentum-lane consumers. Not an
M13 question — revisit once one exists.

---

## 8. Risks and unknowns

Real risks that could reshape or stall M13. Not blockers — things
worth watching.

- **TVM 0.25 ABI drift is a partial-rewrite, not a patch.** 13.1's
  spike is a binary go/no-go. Mitigation: if 13.1 uncovers structural
  drift (renamed load-bearing structs, gone-away PackedFunc
  conventions, unrecognizable Relax bytecode), the milestone stops
  and reports. The alternatives — either commit multi-week rewrite
  budget, or park the fork as an artifact and revisit if TVM
  upstream ships an official wasm runtime — get evaluated at that
  gate, not now.

- **Relax bytecode format continues to move in 0.26/0.27.** Cognition
  owns the drift treadmill going forward. Estimate: ~1-3 days per
  TVM minor bump to re-sync. Documented in the completion doc so
  future sessions budget for it. Mitigation: pin cognition's TVM
  version deliberately; upgrade cadence is a business decision, not
  a technical requirement.

- **CMake ↔ Cargo build ergonomics.** `build.rs` invoking `cmake`
  against a vendored C tree is a known pain point (see
  phonemizer-provider-piper's `build.rs`). Cross-compilation for
  `wasm32-wasip1` from arm64-apple-darwin needs wasi-sdk installed
  in a predictable location. Fresh-clone friction. Mitigation: `README.md`
  in the crate documents wasi-sdk install path and env vars.

- **DLPack/tensor layout mismatch between compiled artifact and
  runtime port.** TVM's Relax executable serializes tensor shapes;
  the runtime deserializes them. Any DLPack version bump between
  cognition's `tvm_compile.py` output (TVM 0.25) and the ported
  runtime's expectations (patched to TVM 0.25) is a correctness
  bug that only surfaces at 13.3/13.4. Mitigation: 13.2's toy
  program exercises the DLPack path with a trivial shape first.

- **Perf may not justify effort.** Even after landing, `tvm-wasm`
  may still be significantly slower than `tvm-native`, and there's
  no `ort-wasm` to compare against. The value is proving the
  browser-target *works*, not that it wins. Framing in the perf doc
  matters — see 13.8.

- **Wall-27f/g regressions leak in.** The composed-wasm variant
  rides the same JSPI rails the M-adopt work stabilized. If a wasm
  export shape the runtime uses trips the same coercion path
  wall-27e/f/g fixed, the mechanism is now-understood but debugging
  cost is real. Mitigation: cognition has the debugging playbook;
  the wall-27 investigation doc is the runbook.

- **Submodule cost on fresh clones.** `git submodule update --init
  --recursive` becomes a required setup step. Mitigation: `scripts/`
  update to include it in setup helpers.

- **Milestone budget.** If 13.1 takes multiple days and 13.2 uncovers
  a structural runtime bug requiring a real fix (not a patch), M13
  budget balloons. Same discipline as M9's §8 last bullet: honest
  failure mode is "the port is viable in principle but needs more
  than one milestone can absorb"; the completion doc should say so
  rather than slip into open-ended rewrite work.

---

## 9. Summary of decisions

Load-bearing choices, all recommended defaults, all overridable:

| # | Decision | Choice |
| --- | --- | --- |
| §3.1 | Fork location | `tegmentum/tvm-rt-wasm` (done) |
| §3.2 | Vendoring | git submodule under `crates/tvm-runtime-component/vendor/` |
| §3.3 | Crate shape | New `crates/tvm-runtime-component/` |
| §3.4 | Execution model | Relax VM only |
| §3.5 | Accelerators | CPU only |
| §3.6 | Provider location | Composed into `inflect.composed.tvm-wasm.wasm`, parallel to host-runtime variant |
| §3.7 | Deferred scope | Graph Executor, Relay VM, AoT, CUDA, WebGPU, JS glue, examples — all dropped |
| §3.8 | Upstream reunification | Out of scope; fork is terminal |
| §5 | Native TVM path fate | Stays in-tree as regression control + performance ceiling |

Four open questions (§7). All four have recommended answers; the
genuine forks are §3.4 (Relax-only vs multi-backend) and §3.6
(compose variant vs replace); recommended answers keep M13 tractable,
alternatives significantly expand scope.

---

## 10. Reference

- [`docs/architecture.md`](architecture.md) Part I §11 — the
  semantic-abstraction invariant M13 preserves.
- [`docs/architecture.md`](architecture.md) Part II §1–§30 — the
  TVM/AOT architecture proposal; §6 and §18 are the tvm-rt-wasm
  assessment M13 acts on.
- [`docs/adr-0004-second-provider-proof.md`](adr-0004-second-provider-proof.md)
  — the ADR M13's completion vindicates (or falsifies).
- [`docs/milestone-9-plan.md`](milestone-9-plan.md) §2.4, §3.1 —
  where M9 declared browser TVM out of scope and named tvm-rt-wasm
  as the blocker.
- [`docs/milestone-9-completion.md`](milestone-9-completion.md)
  §374-377 — the "confirmed dead" call.
- [`docs/host-tvm-runtime-plan.md`](host-tvm-runtime-plan.md) — the
  wit interface shape M13's ported runtime satisfies.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the native
  comparison M13 extends with the third row.
- [`docs/wall-27-investigation.md`](wall-27-investigation.md) — the
  JSPI/canonical-ABI rails M13 rides.
- [`crates/inflect-tvm-kernel/`](../crates/inflect-tvm-kernel/) —
  the native path M13 parallels for correctness comparison; source
  of `tvm_compile.py` producing the artifacts M13's runtime consumes.
- [`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/)
  — the wasm-side provider whose `host:tvm-runtime` import M13's
  runtime satisfies.
- [`crates/phonemizer-provider-piper/`](../crates/phonemizer-provider-piper/)
  — the "C-library-linked-into-wasm-component" pattern M13 mirrors.
- [`tegmentum/tvm-rt-wasm`](https://github.com/tegmentum/tvm-rt-wasm)
  — the fork M13 ports forward.
- [`yanghaku/tvm-rt-wasm`](https://github.com/yanghaku/tvm-rt-wasm)
  — the 2023 snapshot; upstream is dormant.
- [Apache TVM 0.25 release notes](https://github.com/apache/tvm/releases/tag/v0.25.0).
- [wasi-sdk releases](https://github.com/WebAssembly/wasi-sdk/releases)
  — the toolchain the fork's CMake `USE_WASI_SDK=ON` path consumes.
