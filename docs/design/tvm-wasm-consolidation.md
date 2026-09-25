# tvm-wasm consolidation into wasmos

**Status:** LANDED 2026-09-25. Subtree at `wasmos/tvm-wasm/`, submodule at `wasmos/tvm-wasm/vendor/tvm-wasm` pointing at `github.com/tegmentum/tvm-wasm.git`.

**Source repo:** `~/git/tvm-wasm/` (local dir) → `github.com/tegmentum/tvm-wasm.git` (upstream), current branch `main`. Kept as a sibling checkout post-import for historical reference; the in-tree copy is authoritative.

**Target:** `wasmos/tvm-wasm/` (nested workspace, mirroring `fortunecookie/`, `girder/`, `wasm-machine/`, `wasm-cm/`, `wasm-continuity/`, `wasi-rs/`, `vela-wasm/`, `wasmos-crdt/`, `browser-wit/`, `feature-creature/`).

## What is tvm-wasm?

Tiered virtual memory substrate for WebAssembly:

- **`tvm-core`** — vocabulary: `Region`, `Handle`, `RegionKind`, `AllocatorKind`, `PlacementPolicy`, `TvmError`. `#![no_std]`-friendly.
- **`tvm-wasmtime`** — the wasmtime integration surface: `TvmHost` (per-actor), `SharedTvmHost` (Arc-shared), `PerActorTvmHost` (budgeted wrapper), the "component" bindings (canonical ABI), the "raw imports" fast path (SIR-style scalar ABI, one host scratch copy, i32 error codes), and `WasmosImportedRegion` (SharedMemory-backed peer of `ImportedRegion`, added D2 Session 6).
- **`tvm-guest-mm`** + `tvm-guest-mm-rt` + `tvm-guest-mm-link` + `tvm-guest-rt` — guest-side companions.
- **`tvm-test-harness`** + `tvm-tests` — the shared conformance suite.
- **`bench-framework/runner*`** — micro-benchmarks (`runner` under wasmtime, `runner-wasmer` under wasmer).

Wasmtime pin matches wasmos's (48.0.1). No pin divergence to hide — nested-workspace shape is per-convention, same as `feature-creature/`.

## Why the nested-workspace pattern

Every prior consolidation (`fortunecookie`, `girder`, `wasm-machine`, `wasm-cm`, `wasm-continuity`, `wasmos-crdt`, `vela-wasm`, `browser-wit`, `wasi-rs`, `wasi-fs-overlay`, `browser-wasi`, `feature-creature`) sits under wasmos's root via a nested `[workspace]`, listed in the top-level `exclude = [...]` so the outer `cargo build --workspace` walk doesn't descend. Each keeps its own toolchain pins, edition, license, and workspace-package block; each retargets outward path deps on import with a documented rule.

tvm-wasm's edition-2024 + license workspace-package block is already compatible with wasmos's, but the nested-workspace pattern gives per-package version freedom for the crates (`tvm-core` currently at 0.1.0), keeps the bench-framework isolated (excluded members list preserved verbatim), and doesn't require merging tvm-wasm's exclude list with wasmos's.

## Consolidation shape

- **Full-history subtree.** `git subtree add --prefix=tvm-wasm ~/git/tvm-wasm main` (executed 2026-09-25). Every commit in tvm-wasm's history now reachable through wasmos's log.
- **Vendor submodule.** `wasmos/tvm-wasm/vendor/tvm-wasm` → `github.com/tegmentum/tvm-wasm.git`, registered in wasmos's `.gitmodules`. The subtree carries the authoritative in-tree copy; the submodule is an upstream-tracking pointer for cross-checks against unmerged tvm-wasm remote work.
- **Sibling checkout retained.** `~/git/tvm-wasm/` stays around — same convention as `~/git/v86/` after wasm-machine's consolidation. The uncommitted `cargo fmt`-only diff in the sibling checkout was stashed before import; that state is recoverable if wanted, but the imported HEAD (`0f33051b`) is the authoritative baseline for future work in wasmos.

## Outward path-dep retargeting on import

Two lines in `tvm-wasm/Cargo.toml`'s `[patch."https://github.com/tegmentum/wasmos.git"]` block:

| Before | After |
|---|---|
| `path = "../wasmos/runtime/api"` | `path = "../runtime/api"` |
| `path = "../wasmos/runtime/wasmtime/v48"` | `path = "../runtime/wasmtime/v48"` |

The imported tree is now a sibling of `runtime/` under wasmos's root, not a sibling of a top-level `wasmos/` directory.

## Inward path-dep retargeting on consumers

Seven external repos + one in-workspace consumer needed a path bump. All landed with the consolidation:

| Repo | Old path | New path | Files touched |
|---|---|---|---|
| `wasmos/girder/crates/girder-wasmtime` | `../../../../tvm-wasm/...` | `../../../tvm-wasm/...` | 1 |
| `cognition/crates/{wasmos-host-primitives, wasi-nn-native-host, executorch-runtime-native, tvm-tiered-native-host, wasmos-host-primitives-w48, cognition-verify-native-all-executorch, inflect-component-wasmos-linked, tvm-tiered-demo}` | `../../../tvm-wasm/...` | `../../../wasmos/tvm-wasm/...` | 8 |
| `chimeradb/Cargo.toml` | `../tvm-wasm/...` | `../wasmos/tvm-wasm/...` | 1 |
| `sqlink/Cargo.toml` | `../tvm-wasm/...` | `../wasmos/tvm-wasm/...` | 1 |
| `datafission/{Cargo.toml, crates/df-wasm-guest/Cargo.toml}` | `../tvm-wasm/...` / `../../../tvm-wasm/...` | `../wasmos/tvm-wasm/...` / `../../../wasmos/tvm-wasm/...` | 2 |
| `fijivm/crates/fiji-girder-actor` | `../../../tvm-wasm/...` | `../../../wasmos/tvm-wasm/...` | 1 |
| `sqlite-wasm/*` | `git = "https://github.com/tegmentum/tvm-wasm.git"` | (unchanged — git-dep still resolves through the live upstream) | 0 |

`.claude/worktrees/agent-*` copies in fijivm are ephemeral session working trees; not fixed.

`sqlite-wasm` consumes tvm-wasm through `git = "..."` rather than a path dep, so its resolution goes through crates.io / the github origin, which the consolidation does not touch. Those consumers keep working via the upstream mirror.

## Verification

- `cd wasmos && cargo build -p girder-wasmtime` — clean.
- `cd wasmos/girder && cargo test -p girder-runtime -p girder-wasmtime` — **74/74** green.
- `cd wasmos/tvm-wasm && cargo test --workspace --exclude tvm-bench-runner --exclude tvm-bench-runner-wasmer` — **317/317** green.
- `cargo metadata` clean on `cognition`, `chimeradb`, `sqlink`, `datafission`, `fijivm`.

## Wasmos-root exclude update

Added `"tvm-wasm"` to the `exclude = [...]` list in wasmos's top-level `Cargo.toml`, adjacent to `"wasm-machine"`. Docstring records the 8-member workspace shape + outward path-dep retarget rule + inward-consumer bump summary.
