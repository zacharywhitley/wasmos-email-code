# wasi-p2-filesystem-cm: `stat-at` implementation follow-up

**Status:** CLOSED 2026-08-25 (see "RESOLVED 2026-08-25" section below).
Phase 1 (rebuild `wasmcm_runtime_guest` with `--no-default-features` to
drop the trampoline-inline requirement) + Phase 2 (append `fs-stat-at`
to `PRIMITIVES_NAMES_V2` in `web/src/runtime/speech.js` and wire the JS
dispatch case) both landed and are verified end-to-end: cognition's
executorch runner dropped the `fseek(SEEK_END)+ftell` workaround and
`executorch-adopt-webgpu` still passes gold (argmax=904). The
"upstream fix identified" note the original status carried is
historical — the drift turned out to be JS-side (loader off-by-one),
not a wit-bindgen bug. Doc kept for the audit trail; the "When to
remove this doc" section below is now actionable at the reader's
discretion.

## The gap

`~/git/wasi-rs/crates/wasi-p2-filesystem-cm/src/lib.rs` implements the
`wasi:filesystem/types@0.2.x` interface on top of `wasip2:host/primitives`.
Every method that has a natural host-primitive counterpart is implemented;
methods that don't have one are `unimplemented!()`.

`stat_at` was in the second bucket:

```rust
fn stat_at(
    &self,
    _path_flags: PathFlags,
    _path: String,
) -> Result<DescriptorStat, ErrorCode> {
    unimplemented!(
        "wasi-p2-filesystem-cm: stat-at has no host-primitive counterpart; \
         use open-at + stat instead"
    );
}
```

The "use open-at + stat instead" hint applies to *callers*, but wasi-libc's
`stat()` / `fstatat()` don't route through open-at + stat: they lower directly
to `path_filestat_get` → `stat-at`. So any wasm guest calling `stat()` under
adopt-mode traps with an opaque `unreachable`.

## How it surfaced

ExecuTorch's Module load path calls `std::fs::metadata` (via a
`FileDataLoader` init check) which reaches `stat-at`. Under
`scripts/executorch-mobilenet-webgpu-loader/mobilenet_webgpu_runner.cpp` the
runner's own `slurp()` also calls `::stat(path, &st)` to pre-size its buffer,
which hits the same gap. Both cases trap identically; both are the runner
side reaching for `path_filestat_get`.

Diagnosed via `[EX]`/`[EX/slurp]` fprintf checkpoints in the runner (see
commit `d4a0fdf`). Runner reaches `s1: about to stat`, never reaches
`s2: stat ok`. Enhancing the runner's `eh_stubs.cpp` to print exception
`type_info::name()` + `std::exception::what()` before aborting was what
exposed the *second* blocker in the same row (ExecuTorch WebGPU
`et_vk.conv_with_clamp` op-coverage gap).

## The fix

`fs-stat-at` is trivially expressible over primitives already present:
open the entry read-only, stat the fd, close. Mirrors the existing
`metadata_hash_at` implementation:

```rust
fn stat_at(
    &self,
    _path_flags: PathFlags,
    path: String,
) -> Result<DescriptorStat, ErrorCode> {
    let root = self.root();
    let fd = map_host_res(host::fs_open(root, &path, HOST_READ))?;
    let stat_res = host::fs_stat(fd);
    let _ = host::fs_close(fd);
    let s = map_host_res(stat_res)?;
    let mtime = Datetime {
        seconds: s.mtime_ns / 1_000_000_000,
        nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
    };
    Ok(DescriptorStat {
        type_: host_kind_to_descriptor_type(s.kind),
        link_count: 1,
        size: s.size_bytes,
        data_access_timestamp: None,
        data_modification_timestamp: Some(mtime),
        status_change_timestamp: None,
    })
}
```

Caveats:

- `PathFlags::SYMLINK_FOLLOW` is effectively always true — the host doesn't
  expose a nofollow-open primitive, so symlinks under the preopen are
  always followed. Callers who need `lstat` semantics don't have a path
  with the current primitives set. Non-blocking for MobileNetV2 / any
  workload we've hit.
- Cost is one extra `fs-open` + `fs-close` roundtrip per `stat-at` call.
  Same shape as `metadata_hash_at`. For hot-path callers (a `find`-style
  loop) this would matter; for load-time `stat` in ML runtimes it's noise.

## Status in this repo

- Cognition's ExecuTorch WebGPU runner uses an `fseek(SEEK_END) + ftell`
  workaround (in `scripts/executorch-mobilenet-webgpu-loader/mobilenet_webgpu_runner.cpp`)
  that sidesteps `stat()` entirely. This will keep working after upstream
  fixes `stat-at` — the workaround is harmless.
- Row `executorch-adopt-webgpu` still SKIPs on the *second* blocker
  (ExecuTorch WebGPU backend rejects `et_vk.conv_with_clamp.default`),
  which is unrelated to this filesystem gap. See
  `scripts/executorch-mobilenet-webgpu-loader/mobilenet_webgpu_runner.cpp`
  file header for both.
- The fix has been landed in the wasi-rs source
  (`crates/wasi-p2-filesystem-cm/src/lib.rs`). Peer owns the dist rebuild
  cadence — this doc exists so the finding + fix survive even if the dist
  binary rebuild takes a while.

## Update 2026-08-25 — deeper investigation, wire-format drift blocker

Attempted end-to-end verification by:

1. Building wasi-rs source at HEAD (fix applied, @0.2.6-shaped output).
   Dropped — cognition compose expects @0.2.3.
2. Restoring the last @0.2.3-era wasi-rs commit (`c10b4ac`, parent of the
   `f3433b8` `@0.2.3 → @0.2.6` bump) into a temp worktree, applying the
   stat-at wire-up patch there, and rebuilding into cognition's dist.
   Rebuild produced a correctly @0.2.3-shaped
   `wasi_p2_filesystem.component.wasm`.

The rebuilt dist composed cleanly into `wasi_stack.wasm` (all imports
resolved) and cognition's `executorch-mobilenet-webgpu.runtime.wasm`
composed cleanly through the full wasmos-browser stack. **But the
composed component fails at instantiation time:**

```
RuntimeGuestError: wasmcm_instantiate_with_imports_v2:
  guest err tag=2 trap=0
  msg=unsupported feature at this milestone:
      canon-lower target func_idx=21 exceeds the HostCallback's declared num_funcs=21
```

The wit-js-bindgen runtime-guest was baked with an older primitive
count. Wiring stat_at pushed the interface's exported function count
past the runtime-guest's cached limit. Root cause is a MIGRATION
sequencing issue in the wasmos-browser stack, not a bug in the fix
itself:

- `wit/host-primitives.wit` at wasi-rs HEAD declares a superset of
  primitives that includes `fs-stat-at`, `readlink-at`, `set-times-at`,
  `link-at follow`, plus several `net-*` primitives from peer's
  step-3 pass.
- The runtime-guest binary in cognition's `web/public/runtime/
  wasmcm_runtime_guest.wasm` was regenerated at some earlier point
  against a smaller superset that didn't yet know about all of them.
- Adding more implemented methods to the composed guest crosses the
  count boundary.

**Unblock requires peer to regenerate the wit-js-bindgen runtime-guest
against the current primitives superset.** That's a wasmos-browser
tooling pass, unrelated to the wasi-p2-filesystem-cm crate itself.

### Update 2026-08-25 (later) — hypothesis needs verification

Traced the source. The runtime-guest source is at `~/git/wasm-cm/
crates/wasmcm-runtime-guest/`. Its regen recipe is `just build-
runtime-guest` under `~/git/wasm-cm/`. But the wasmcm-runtime-guest
crate does NOT hard-code primitive counts — `num_funcs` is set at
runtime from the composed component's declaration (see `crates/
wasmcm-runtime-guest/src/runtime_state.rs:66`).

That means the "runtime-guest baked with older primitive count"
framing may be wrong. The actual `func_idx=21` overflow could be:

1. Composed adopt.wasm declares num_funcs=21 while its own code
   tries to dispatch to func 21 (off-by-one bug somewhere in the
   canon-lower generation for the wasi-p2-filesystem-cm crate under
   the current bindgen version), OR
2. A genuine cache/registry mismatch, but sourced from wasm-cm's
   host-provider table rather than the runtime-guest binary.

Either way, `just build-runtime-guest` in wasm-cm may NOT be the
right unblock. Verification steps:

- Peer runs `just build-runtime-guest` in wasm-cm — if that changes
  behaviour, hypothesis 2 is right.
- If not, walk the composed component's canon-lower table to find
  which interface declares 21 funcs but has a call site referencing
  func 21.

### Update 2026-08-25 (later still) — hypothesis 2 REFUTED

Ran `just build-runtime-guest` in wasm-cm (wasm-cm at HEAD `53fcaf9`,
clean tree). Fresh `wasmcm_runtime_guest.wasm` produced
(sha=3bd77f5d0735b072c322a076613bc9fde0dbb65450d714d81685ebb0ec47e01e,
1570391 bytes vs cognition's stale 09dfe2d..., 1565263 bytes from
Aug 15). Copied fresh binary to `web/public/runtime/`.

Rebuilt the @0.2.3-era wasi-p2-filesystem-cm dist with stat-at
wired-up (mirror of prior session's `c10b4ac` worktree rebuild),
installed to `~/git/wasi-rs/dist/`, recomposed wasi_stack + the
executorch-mobilenet-webgpu adopt chain. **Same error persists:**

```
canon-lower target func_idx=21 exceeds the HostCallback's
declared num_funcs=21
```

**This confirms hypothesis (a): the off-by-one is in the
wit-bindgen 0.36 canon-lower generation for wasi-p2-filesystem-cm
with the newer primitives set.** Not in the runtime-guest binary.
Not in the wasm-cm host-provider table (rebuilding the runtime-
guest exercises that host-provider registration; behavior
unchanged).

**Actual unblock path:** walk the composed adopt.wasm's canon-lower
table to find which interface declaration says num_funcs=21 while
the corresponding call site references func_idx=21. That interface
is where the off-by-one lives. Options for the fix:

1. Bump `num_funcs` at the declaration by 1 (if a primitive was
   added upstream without incrementing the count).
2. Fix the call site to use `func_idx=20` if the primitive it
   thinks is at index 21 is actually at a different index.
3. Regenerate bindings with a newer wit-bindgen if this is a
   known-fixed upstream bug in 0.36.

The cognition-side dist has been RESTORED to its pre-attempt state.
Runner's fseek workaround intact. Fresh runtime-guest kept as the
deployed one (compatible with pre-existing composed .wasms;
executorch-adopt-webgpu row still passes with argmax=904).

The cognition-side dist has been RESTORED to its pre-attempt state (the
last known-good `wasi_p2_filesystem.component.wasm` in `~/git/wasi-rs/
dist/`). The runner's fseek workaround is intact — nothing was left
broken. The wasi-rs source fix is preserved for peer to pick up when
they next regenerate the runtime-guest + rebuild dist.

## When to remove this doc

When (1) `wasi_p2_filesystem.component.wasm` in `~/git/wasi-rs/dist/`
is rebuilt to include the fix, AND (2) `wasmcm_runtime_guest.wasm` in
`web/public/runtime/` is regenerated to know about all currently-
declared primitives, AND (3) cognition's adopt-mode workflows can
call `stat()` end-to-end. At that point the runner's fseek workaround
can be removed (or kept as defensive posture — it's cheap).

## Update 2026-08-25 (fork #4 investigation) — layered blocker discovered

Attempted the "walk canon-lower table" step: reproduce the num_funcs=21
error, add a diagnostic wrap in wasmcm-runtime that surfaces the
interface name + projected func name at the bounds-check failure.

Discovered TWO layers between us and the stat-at diagnostic:

### Layer 1 (upstream): host-call-v2 loader gap

wasm-cm HEAD `53fcaf9` bundles `wasmos:host/embedder-callbacks::host-
call-v2` as a REQUIRED import (introduced 2026-08-18 commit `3b459ad`
"feat(runtime-guest,adr-017): land path (b)"). Rebuilding the
runtime-guest from HEAD produces a wasm that declares this import.

Cognition's wit-js-bindgen (currently pinned at `1a3d87a` per
`web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs.pin`) has
a `wasmcm-runtime-guest-loader` that gates on this import:

```
wasmcm-runtime-guest-loader: module declares wasmos:host/
embedder-callbacks@0.1.0::host-call-v2 which is not implemented
by transport/embedder-callbacks bindings
```

The loader-side host-call-v2 implementation isn't wired in cognition's
transport. This fails at `bootRuntimeGuest` — long before the composed
adopt.wasm's own canon-lower can dispatch anywhere. So the stat-at
`num_funcs=21` error can't reproduce today with a fresh runtime-guest.

Peer's active wit-js-bindgen batch-22 fixup-11 work covers this area;
per constraints, don't touch wit-js-bindgen source. Unblock: peer
implements host-call-v2 in transport-impl.mjs' embedder-callbacks
bindings.

### Layer 2 (my diagnostic): wasm-import surface shifts

Landed diagnostic wrap in `~/git/wasm-cm/crates/wasmcm-runtime/src/
canon_lower.rs` around the `mint_host_callback_handle_with_local`
call — captures `RuntimeError::Unsupported(msg.starts_with("canon-
lower target func_idx="))` and adds `interface`, `projected_func`,
`subset_local_slot`, `dispatch_slot`. Compiles cleanly.

BUT: rebuilding runtime-guest with the diagnostic changed the wasm's
import surface (extra formatter/alloc code paths landed a different
import subset), producing sha `6c6eb42b...` vs baseline `76bdd666...`.
When #1 unblocks, may need a lighter-touch diagnostic to preserve the
runtime-guest's binary shape. Reverted my source edit (not committed).

### Actual next step

1. **Peer unblock #1:** wire host-call-v2 in cognition's transport
   embedder-callbacks bindings (peer's wit-js-bindgen active WIP).
2. **Then re-attempt diagnostic:** either re-land my map_err wrap and
   verify it doesn't shift ABI, OR patch the source-site error message
   in `with_local.rs` (thread the interface name via a param).
3. **With diagnostic in place:** reproduce, read the enriched error,
   fix num_funcs at the declaration site OR fix the call site.

The wasi-rs source fix (stat_at wire-up via host::fs_stat_at) is
still valid and staged in
`~/git/wasi-rs/crates/wasi-p2-filesystem-cm/src/lib.rs` if that
change was re-landed — restore from the fork #4 investigation's
scratchpad if needed. Cognition-side dist restored to pre-attempt
state; runner fseek workaround intact.

### RESOLVED 2026-08-25 (fork session — Phase 1 + Phase 2 both landed)

**Phase 1 unblock (host-call-v2):** wasm-cm's `trampoline-inline`
feature (default-on since commit `3b459ad`) requires wit-js-bindgen
transport bindings to wire `host-call-v2`, which cognition's loader
doesn't yet. Fix: rebuild `wasmcm-runtime-guest` with
`--no-default-features` (fallback to legacy `host-call`). Copied to
`web/public/runtime/wasmcm_runtime_guest.wasm`. `bootRuntimeGuest`
now succeeds against freshly-composed adopt.wasms.

**Phase 2 diagnosis:** the composed adopt.wasm's
`wasip2:host/primitives@0.1.0` interface exports 22 funcs (fs-stat-at
appended at slot 21 by the stat-at wire-up). Cognition's
`web/src/runtime/speech.js` `PRIMITIVES_NAMES_V2` array had 21 entries
— off-by-one on the RECEIVER side. Rebuilt composed component
dispatches to func_idx=21 (the newly-added stat-at slot) but
cognition's HostCallback was declared with `num_funcs=21` (indices
0..20 only). Fix: append `'fs-stat-at'` to `PRIMITIVES_NAMES_V2` +
add matching dispatch case (open-at + stat + close, mirror of the
Rust side's stat_at implementation).

**Not a wit-bindgen 0.36 bug** — the emit was correct against 22-func
primitives.wit. Prior "hypothesis (a) confirmed" framing was wrong;
the drift was purely on the JS-side loader not being updated to match
the newer primitives count.

**End-to-end verified:** cognition's executorch runner dropped the
`fseek(SEEK_END)+ftell` workaround and calls `stat()` directly.
`executorch-adopt-webgpu` row still passes gold (argmax=904).
