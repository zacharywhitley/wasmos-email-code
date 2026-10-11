# Option E Phase 2ℓ.8 — guest breadcrumb diagnosis of the post-preopen trap

**Date:** 2026-08-17.
**Status:** DIAGNOSIS ONLY. No fix attempted this pass.
**Verdict:** The trap fires **after** `wasi:filesystem/preopens.get-directories`
returns AND **after** the first `wasi:filesystem/types.[method]descriptor.get-type`
call on the returned preopen descriptor completes fully inside the
`wasi-p2-filesystem-cm` shim. Both the shim's `Ok(DescriptorType::Directory)`
construction and the last "about to return Result" breadcrumb execute
successfully. Trap position: **between the shim's `get_type` returning and
the p1 adapter's next observable action** — i.e., inside the
composition-internal trampoline lift/lower for the `Result<DescriptorType,
ErrorCode>` return, or in the wasmtime p1 adapter's dispatch of that
returned value.
**Parent:** [Phase 2ℓ.7 landing](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md).
**Immediate predecessor:** [Phase 2ℓ.7 §5 attribution vectors](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md#5-phase-2ℓ8-gap-characterization).

---

## 0. TL;DR

1. Added `bc`/`bc_u32`/`bc_str` breadcrumb helpers to
   `wasi-p2-filesystem-cm/src/lib.rs` that call
   `wasip2:host/primitives.stream-stderr-write` (already imported by
   the shim; the cognition bench driver's primitives bag routes it to
   Node's `process.stderr` at
   `web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs:115`). Discard-on-
   error so instrumentation cannot cascade into a real trap.
2. Instrumented `preopens::get_directories` (10 sites — entry, after
   each host call, per-iter, after `Descriptor::new`, before return);
   `descriptor::get_type` (entry + Preopen arm + File arm + "match
   done, about to return"); plus entry breadcrumbs on `stat`,
   `metadata_hash`, `metadata_hash_at`, `open_at`, `get_flags`, `read`,
   `is_same_object`, `filesystem_error_code`, and `DescriptorImpl::drop`.
3. Rebuilt `wasi_p2_filesystem.component.wasm` (50 KB → 55.9 KB),
   recomposed `wasi_stack.wasm` (159 KB → 164 KB), recomposed the
   host-boundary adopt (476 KB), retranspiled to the `.mjs` output,
   ran the bench with a driver that counts + captures every
   `stream-stderr-write` chunk.
4. **34 stream-stderr-write calls fire, and every one is accounted
   for by a specific breadcrumb site.** The last breadcrumb is
   `descriptor::get_type: match done, about to return Result`. The
   next expected observable (the p1 adapter's follow-up primitive)
   never appears. Trap fires between that final breadcrumb and any
   subsequent action.
5. **Phase 2ℓ.7's H3 attribution vector (ctx-typed emitter path
   uncovered) is REFUTED.** The trap is not in a wit-js-bindgen
   emitter path this arc missed — it is on the sig-typed trampoline
   for `Result<enum, enum>` returns, or in the p1 adapter's
   consumption of that returned value.

---

## 1. Instrumentation

### 1.1 Stderr surface

`wasi-p2-filesystem-cm` already imports
`wasip2:host/primitives@0.1.0`, whose leaf set includes
`stream-stderr-write: func(bytes: list<u8>) -> result<u32, host-error>`.
The cognition bench driver
(`web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs`) satisfies that
primitive with:

```js
bag['stream-stderr-write'] = (bytes) => {
    process.stderr.write(Buffer.from(bytes));
    return { tag: 'ok', val: bytes.length >>> 0 };
};
```

so any `host::stream_stderr_write(&[u8])` call from any shim in the
composed adopt reaches Node's stderr with no extra plumbing.

### 1.2 Helpers

```rust
fn bc(msg: &str) {
    let _ = host::stream_stderr_write(msg.as_bytes());
    let _ = host::stream_stderr_write(b"\n");
}
fn bc_u32(msg: &str, val: u32) { /* msg + " " + base-10 digits + "\n" */ }
fn bc_str(msg: &str, val: &str) { /* msg + " " + val bytes + "\n" */ }
```

`bc_u32` uses a fixed 12-byte stack buffer and manual base-10 encode
to avoid pulling in `format!`/`write!` on the pre-boot path (matters
for later use in `read`/`write` hot paths if this instrumentation
gets kept).

### 1.3 Sites

Entry / branch / pre-return breadcrumbs in:

* `preopens::get_directories` — enter, after each host call, per-loop-
  iter, after `DescriptorImpl::preopen`, after `Descriptor::new`,
  after `out.push`, loop done + len, about-to-return.
* `descriptor::get_type` — enter, Preopen arm, File arm + fd, after
  `fs_stat`, "match done, about to return Result".
* `descriptor::stat` — enter, Preopen arm, File arm + fd, after
  `fs_stat`, about-to-return.
* `descriptor::metadata_hash` / `metadata_hash_at` — enter + fd/path.
* `descriptor::get_flags` — enter + about-to-return.
* `descriptor::open_at` — enter + path, before/after `fs_open`,
  about-to-return.
* `descriptor::read` — enter, fd, IsDirectory branch.
* `descriptor::is_same_object` — enter.
* `types::filesystem_error_code` — enter.
* `DescriptorImpl::drop` — enter + Preopen/File split.

All on branch `feat/wasi-rs-boot-time-breadcrumbs` at
`~/git/wasi-rs`.

## 2. Reproduction + capture

### 2.1 Rebuild

```
$ cd ~/git/wasi-rs
$ cargo build -p wasi-p2-filesystem-cm --target wasm32-unknown-unknown --release
$ wasm-tools component new target/wasm32-unknown-unknown/release/wasi_p2_filesystem_cm.wasm \
    -o dist/wasi_p2_filesystem.component.wasm
$ ls -l dist/wasi_p2_filesystem.component.wasm
-rw-r--r-- ... 55905 ...  # was 50736 before instrumentation
```

### 2.2 Rebuild cognition shim stack + adopt + transpile

```
$ cd ~/git/cognition
$ wac compose scripts/wasi-stack.wac \
    -d "wasi-rs:io=$HOME/git/wasi-rs/dist/wasi_p2_io.component.wasm" \
    -d "wasi-rs:cli=$HOME/git/wasi-rs/dist/wasi_p2_cli.component.wasm" \
    -d "wasi-rs:clocks=$HOME/git/wasi-rs/dist/wasi_p2_clocks.component.wasm" \
    -d "wasi-rs:random=$HOME/git/wasi-rs/dist/wasi_p2_random.component.wasm" \
    -d "wasi-rs:filesystem=$HOME/git/wasi-rs/dist/wasi_p2_filesystem.component.wasm" \
    -o target/wasm32-wasip1/release/wasi_stack.wasm
$ bash scripts/compose-runtime-ort-hostboundary.sh
$ bash scripts/transpile-runtime-ort-hostboundary.sh
```

### 2.3 Bench under instrumented capture

Wrapped the driver's primitives bag to record every
`stream-stderr-write` chunk length + content into an in-memory list
before also writing to Node's stderr (see
`scratchpad/bench-with-stderr-echo.mjs`). One iter, no warm-up.

## 3. Observed breadcrumb sequence

### 3.1 34 chunks in order (post-run dump)

| # | len | site |
| ---: | ---: | --- |
| 1 | 37 | `get_directories: enter` |
| 2 | 1 | `\n` |
| 3 | 59 | `get_directories: after fs-preopen-count, n =` |
| 4 | 1 | ` ` (space) |
| 5 | 1 | `1` (n=1 as ASCII digit) |
| 6 | 1 | `\n` |
| 7 | 56 | `get_directories: after Vec::with_capacity` |
| 8 | 1 | `\n` |
| 9 | 46 | `get_directories: loop iter, i =` |
| 10 | 1 | ` ` |
| 11 | 1 | `0` |
| 12 | 1 | `\n` |
| 13 | 61 | `get_directories: after fs-preopen-name, name =` |
| 14 | 1 | ` ` |
| 15 | 0 | (bug — see §3.3) |
| 16 | 1 | `\n` |
| 17 | 61 | `get_directories: after DescriptorImpl::preopen` |
| 18 | 1 | `\n` |
| 19 | 68 | `get_directories: after Descriptor::new (resource-new)` |
| 20 | 1 | `\n` |
| 21 | 46 | `get_directories: after out.push` |
| 22 | 1 | `\n` |
| 23 | 52 | `get_directories: loop done, out.len =` |
| 24 | 1 | ` ` |
| 25 | 1 | `1` |
| 26 | 1 | `\n` |
| 27 | 51 | `get_directories: about to return Vec` |
| 28 | 1 | `\n` |
| 29 | 32 | `descriptor::get_type: enter` |
| 30 | 1 | `\n` |
| 31 | 47 | `descriptor::get_type: Preopen -> Directory` |
| 32 | 1 | `\n` |
| 33 | 61 | `descriptor::get_type: match done, about to return Result` |
| 34 | 1 | `\n` |
| — | — | **TRAP: `unreachable`** |

Lengths uniquely identify each breadcrumb site — the byte content
scrambling in §3.3 does not obscure the sequence.

### 3.2 What the sequence proves

* `preopens::get_directories()` executes end-to-end for one preopen
  (`n=1`, `/models`) and constructs a `Vec<(Descriptor, String)>` of
  length 1 before returning.
* The p1 adapter (wasmtime `wasi-preview1-component-adapter` in the
  cargo-component-produced smoke consumer) receives the Vec, extracts
  the descriptor + name, and calls
  `wasi:filesystem/types.[method]descriptor.get-type` on it.
* The shim's `get_type` runs its `Kind::Preopen` arm, emits both the
  arm-specific breadcrumb ("Preopen -> Directory") and the post-match
  breadcrumb ("match done, about to return Result"), constructs
  `Ok(DescriptorType::Directory)`, and hands control back to the
  wit-bindgen-emitted return path.
* No further breadcrumb fires. No `fs-open`, no `fs-stat`, no
  primitive of any kind. Trap fires in the return path or in what
  the p1 adapter does immediately after receiving the returned value.

Verified by counting: 34 stream-stderr-write calls received =
exactly the write count of the enumerated sites 1..34. No missing
site, no extra site.

### 3.3 Secondary finding — byte content scrambling in the list<u8> arg lift

Every observed chunk has the **correct length** but the **byte
content is not what the shim wrote:**

* Static-`&str` msg bytes (`.rodata` in the shim's linear memory)
  arrive as an all-zero payload of the expected length.
* ASCII digits '0' / '1' arrive as raw byte values 0x00 / 0x01
  (i.e., low nibble preserved, high nibble zeroed — but see below,
  the pattern is not consistent).
* Space (0x20) and newline (0x0A) both arrive as 0x00.
* The 7-byte `String` value returned from `fs_preopen_name(0)`
  (`"/models"`) arrives as a **zero-length** slice (chunk #15).

This is presumably the same class of marshaling bug as the primary
trap: something in the composition-internal trampoline that lowers
the `bytes: list<u8>` arg for the shim's `stream-stderr-write` call
into what the outer JS bag sees is mis-reading the source memory /
mis-computing the length for heap-based slices. It does not perturb
the shim's own control flow (the writes still fire, control
progresses), so it does not undermine the primary finding.

Recording it here because it is a plausible partial reduction of
the primary trap: **the same lift/lower path that scrambles a
`list<u8>` argument may be scrambling the `Result<DescriptorType,
ErrorCode>` return** of the shim's `get_type` — the return record
would then have a garbage discriminant, and the p1 adapter's read
of it hits an `unreachable!()` branch in its own dispatch on the
"impossible" descriptor-type value.

## 4. Cross-reference against Phase 2ℓ.7 §5 attribution vectors

| Vector | Confidence pre-P2ℓ.8 | Post-P2ℓ.8 |
| --- | --- | --- |
| V1 — guest-internal `stream-error` variant | LOW | STILL LOW (no stream boundary crossed pre-trap) |
| V2 — descriptor.stat 104-byte memcpy wrong | MEDIUM | REFUTED (`stat` is never called before trap; `get_type` is the first types-method touched, not `stat`) |
| V3 — ctx-typed emitter path uncovered | MEDIUM-HIGH | REFUTED (the trap-adjacent call is `[method]descriptor.get-type`, a sig-typed boundary the arc has been improving) |

New leading vector emerging from this pass:

* **V4 — `Result<enum, enum>` return marshaling for the sig-typed
  `[method]descriptor.get-type` trampoline is byte-wrong.** Consistent
  with the §3.3 secondary finding that `list<u8>` arg marshaling in
  the SAME trampoline direction (shim → outer JS) is producing
  zero-length or zero-content slices. `Result<DescriptorType,
  ErrorCode>` is 2 bytes canonical-ABI (1-byte disc + 1-byte payload;
  ErrorCode is 30+ variants → 1 byte, DescriptorType is 8 variants →
  1 byte). If the current emitter emits the 8-byte Aggregate fallback
  for it — plausible because neither DescriptorType nor ErrorCode
  fit the Phase 2ℓ.6/7 RecordAggregate or Flags shape — then the
  fallback is reading 8 bytes when only 2 are valid, and the upper
  6 are garbage from the shim's stack.

## 5. Concrete fix hypothesis for Phase 2ℓ.9

**Primary hypothesis (V4):** the sig-typed emitter's Aggregate
fallback is firing for `Result<enum, enum>` returns from cross-scope
trampoline sites, delivering 8 bytes into the p1 adapter's return
slot when the canonical-ABI size is 2 bytes. The 6 bytes of garbage
either corrupt the outer discriminant (making the adapter's arm
dispatch pick the wrong branch and hit unreachable!()) or corrupt
adjacent state on the adapter's return-value stack frame.

**Fix scope estimate:**

* **Repo:** `wit-js-bindgen` (specifically `src/emit/transpile.rs`).
* **Site:** the sig-typed variant emitter — currently handles
  `Result<POD, POD>`, `Result<RecordAggregate, enum>` (Phase 2ℓ.7),
  `Result<Flags, enum>` (Phase 2ℓ.7). Need to add exact-size marshaling
  for `Result<enum, enum>` — the "both arms are simple enums" case.
  The fix pattern mirrors Phase 2ℓ.7's RecordAggregate handling but
  with a `Enum { size: 1|2|4, align: same }` `WitPrimType` variant
  extracted from `ComponentDefinedType::Enum`.
* **LOC:** ~40-80 lines in `defined_to_prim` + `arm_layout` +
  `emit_cross_scope_trampoline_body` (add `Enum` variant to the
  match arms exactly like Phase 2ℓ.7 added `RecordAggregate` and
  `Flags`), plus a fixture and 1-2 tests.
* **Falsifier for V4:** dump the `transpile.rs` output for the
  `[method]descriptor.get-type` trampoline. If the emitter emits an
  8-byte Aggregate fallback memcpy for the return, V4 is confirmed
  and the fix is the RecordAggregate/Flags recipe adapted for Enum.
  If the emitter is already emitting a bytes-exact 2-byte memcpy,
  V4 is refuted and V4b (see below) is next.
* **Alternate V4b — the trampoline is bytes-exact but the disc
  guard is checking against wrong values.** Same fix locus but
  narrower — a single-line width fix in the discriminant check.

**Secondary hypothesis (from §3.3):** the `list<u8>` arg
lift/lower for cross-scope calls (specifically, shim → host-primitive
imports where the outer world exposes the primitive) is dropping the
length or reading the payload from the wrong linear memory. If the
same code path handles both the `list<u8>` arg AND the enum-arm
returns, one fix closes both.

**Fix is NOT in wasi-rs.** The shim's `get_type` code executes
correctly end-to-end; the shim already returns
`Ok(DescriptorType::Directory)` — the canonical-ABI-correct value
for a preopen directory. Modifying the shim (e.g., changing the
`DescriptorType` variant returned) would just shift which
`unreachable!()` branch fires in the p1 adapter and would not fix
the underlying marshaling gap.

## 6. Files touched

**wasi-rs (feature branch, PUSHED):**

* `feat/wasi-rs-boot-time-breadcrumbs` at
  `~/git/wasi-rs` — instrumentation retained on the branch so
  Phase 2ℓ.9 can re-run the diagnosis after applying the fix (or
  keep it around for future Gap-D-class diagnosis on other adopt
  lanes).
* `crates/wasi-p2-filesystem-cm/src/lib.rs` — added `bc`/`bc_u32`/
  `bc_str` helpers + breadcrumbs at ~25 sites.

**Cognition (local main, UNPUSHED):**

* `docs/wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md`
  — this document.
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.wasm` +
  `.transpiled.mjs` + `.pin` — regenerated with the instrumented
  wasi-rs artifacts. **These are re-regenerable from source and
  Phase 2ℓ.9 will overwrite them once the fix lands; do NOT commit
  the breadcrumb-version transpile pin.**

**wit-js-bindgen:** NOT touched.

**Peer's Lane 2 f16 WIP (`web/src/embed-e5/`, `web/src/embed/`):**
UNTOUCHED (peer's uncommitted untracked work).

## 7. Cross-refs

* Parent (Phase 2ℓ.7 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l7-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md)
* Grandparent (Phase 2ℓ.6 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l6-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l6-landing.md)
* Original trap diagnosis:
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen pin (unchanged from Phase 2ℓ.7): `04471da`.
* Instrumented reproducer:
  `scratchpad/bench-with-stderr-echo.mjs` (session-scoped).
* Raw breadcrumb capture:
  `scratchpad/phase2l8-echo-v2.log` (session-scoped).
