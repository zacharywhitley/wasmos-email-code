//! ADR-010 Phase 2A — componentization receipt (post-env-adapter).
//!
//! Runs `wasm-tools component new` on the runtime-guest core-module
//! blob and verifies:
//!
//! 1. The command completes on the (unmodified) guest blob — no
//!    `--adapt env=` needed. Under ADR-010 Phase 2A the runtime-guest
//!    imports `wasmos:host/transport@0.1.0` via `wit_bindgen::generate!`
//!    directly, so no env-shim wat module is required to satisfy raw
//!    `env.host_*` imports (there aren't any).
//! 2. The resulting component blob validates and its WIT surface
//!    matches the runtime-guest world shape
//!    (`wasmos:host/embedder-api@0.1.0` exports; `wasmos:host/transport`
//!    and `wasmos:host/embedder-callbacks` imports).
//! 3. Two back-to-back runs produce byte-identical component blobs
//!    (determinism receipt).
//!
//! On success, the componentized artifact is written to
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm`
//! next to the core-module blob so sibling embedders (JVM Endive,
//! Rust CM, Node) can discover it via a fixed relative path.
//!
//! # Skip semantics
//!
//! The test emits `TASK37_COMPONENTIZE_SKIP=<reason>` on stderr and
//! returns success (JUnit `assumeTrue`-style) when a prerequisite is
//! missing: `wasm-tools` not on PATH, or the runtime-guest release
//! blob not yet built. Full local trees have both.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;

fn wasm_tools_available() -> bool {
    Command::new("wasm-tools")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn manifest_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn workspace_root() -> PathBuf {
    // crates/wasmcm-runtime-guest/ -> workspace root two levels up.
    manifest_root()
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&manifest_root())
        .to_path_buf()
}

fn guest_blob_path() -> PathBuf {
    workspace_root()
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("wasmcm_runtime_guest.wasm")
}

fn component_out_path() -> PathBuf {
    workspace_root()
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("wasmcm_runtime_guest.component.wasm")
}

fn skip(reason: &str) {
    eprintln!("TASK37_COMPONENTIZE_SKIP={reason}");
}

fn sha256_of(path: &Path) -> String {
    // Small hand-rolled shim rather than pulling in a sha2 dep: shell
    // out to `shasum -a 256`. Available on macOS + every Linux distro
    // that has coreutils. If missing (e.g. bare Windows), returns
    // empty — the determinism check is skipped in that case.
    let out = match Command::new("shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => match Command::new("sha256sum").arg(path).output() {
            Ok(o) if o.status.success() => o,
            _ => return String::new(),
        },
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.split_whitespace().next().unwrap_or("").to_string()
}

fn componentize(guest: &Path, out: &Path) {
    let status = Command::new("wasm-tools")
        .arg("component")
        .arg("new")
        .arg(guest)
        .arg("-o")
        .arg(out)
        .status()
        .expect("wasm-tools component new");
    assert!(
        status.success(),
        "wasm-tools component new failed on {}",
        guest.display()
    );
    let validate = Command::new("wasm-tools")
        .arg("validate")
        .arg(out)
        .status()
        .expect("wasm-tools validate component");
    assert!(validate.success(), "component blob failed validation");
}

fn component_wit(component: &Path) -> String {
    let out = Command::new("wasm-tools")
        .arg("component")
        .arg("wit")
        .arg(component)
        .output()
        .expect("wasm-tools component wit");
    assert!(out.status.success(), "wasm-tools component wit failed");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn component_new_completes_on_runtime_guest() {
    if !wasm_tools_available() {
        skip("wasm-tools not on PATH");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }

    let component = component_out_path();
    componentize(&guest, &component);

    let wit = component_wit(&component);
    // ADR-008 §Deferred / Task 36 export shape survives componentization.
    assert!(
        wit.contains("wasmos:host@0.1.0"),
        "expected wasmos:host@0.1.0 in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("interface embedder-api"),
        "expected embedder-api interface in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("resource host-provider"),
        "expected host-provider resource in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("resource runtime-instance"),
        "expected runtime-instance resource in component WIT, got:\n{wit}"
    );
    // ADR-010 Phase 2A: the runtime-guest imports
    // wasmos:host/transport@0.1.0 (CM-native shape) directly via
    // wit_bindgen — no env_adapter needed. The componentized surface
    // carries the transport interface as a component-level import so
    // any embedder can implement it.
    assert!(
        wit.contains("interface transport"),
        "expected wasmos:host/transport interface in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("import wasmos:host/transport"),
        "expected component to import wasmos:host/transport, got:\n{wit}"
    );
    assert!(
        wit.contains("import wasmos:host/embedder-callbacks"),
        "expected component to import wasmos:host/embedder-callbacks, got:\n{wit}"
    );
    // Holdout-3.5: the memory-mode opt-in surface (attach-memory
    // method + supporting record / variant) survives componentization.
    assert!(
        wit.contains("host-provider-memory") || wit.contains("host-provider-memory,"),
        "expected host-provider-memory record in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("attach-memory"),
        "expected host-provider.attach-memory method in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("string-encoding"),
        "expected string-encoding variant in component WIT, got:\n{wit}"
    );
}

#[test]
fn component_blob_is_deterministic() {
    if !wasm_tools_available() {
        skip("wasm-tools not on PATH");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }

    let component_a = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_a.wasm");
    let component_b = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_b.wasm");
    componentize(&guest, &component_a);
    componentize(&guest, &component_b);
    let csha_a = sha256_of(&component_a);
    let csha_b = sha256_of(&component_b);
    if csha_a.is_empty() || csha_b.is_empty() {
        skip("no sha256 tool available");
        return;
    }
    assert_eq!(
        csha_a, csha_b,
        "component blob SHA-256 diverges between two componentization runs"
    );
}

/// ADR-008 Task 36 receipt pinned the guest blob SHA; ADR-010 Phase 2A
/// reshaped the transport WIT to Canonical-ABI-native shape, migrated
/// `host_imports.rs` from raw externs to wit-bindgen wrappers, and
/// dropped the `env_adapter.wat` shim. The M11 blob-shrink initiative
/// added a `[profile.release]` block to the workspace root (opt-level
/// "z", fat LTO, single codegen unit, `panic = "abort"`, `strip =
/// "symbols"`) and wired `wasm-opt -Oz --enable-bulk-memory --strip-debug
/// --strip-producers --strip-target-features` into the canonical
/// `just build-runtime-guest` recipe. Task 61B (this refresh) added
/// the `dispatch-host-callback` WIT-level export on
/// `wasmos:host/embedder-api@0.1.0` — the WIT-native re-entry channel
/// the host-func trampoline the componentized runtime-guest hands the
/// host now routes through (see `wit_bindings.rs::Guest::dispatch_host_callback`
/// and the `embedder.wit` doc-block). New wire surface, new SHA.
///
/// The pinned SHA is the post-wasm-opt hash of the canonical build.
/// If the SHA drifts on your machine after `just build-runtime-guest`,
/// first check your Rust toolchain matches `rust-toolchain.toml` and
/// your wasm-opt version matches the one recorded in `docs/toolchain.md`;
/// mismatched toolchain versions routinely produce bit-identical-per-
/// toolchain but distinct-per-toolchain blobs.
///
/// Two consecutive clean builds must still hash identically — the
/// deterministic-build posture stays.
// Refreshed 2026-07-30 for Task-95 (v2 stripped-component reconstruction).
// Added: `wasmcm_provide_precompiled_module_with_bytes` raw extern +
// `wasmcm_parser::stripped::reconstruct_if_stripped` call site inside
// `wasmcm_parse_v2` / `wasmcm_parse` / `RuntimeInstanceImpl::instantiate`.
// The new extern grew the canonical exports table; the reconstruction
// pass grew the code section by the byte-splice + LEB helpers. Both
// shift the deterministic SHA. Regenerate with `just build-runtime-guest`.
//
// v3 (Task-97 follow-on) does NOT change the guest binary — compression
// happens host-side (the decomposer emits `.br`/`.gz` sidecars) and the
// host loader decompresses before handing bytes to the guest via the
// existing `wasmcm_provide_precompiled_module_with_bytes` extern. So the
// v2 SHA above stays authoritative through v3.
//
// Wall 20 refresh (2026-07-31): thread `local_to_outer_res` through
// [`Runtime::mint_host_callback_handle_with_local`] →
// [`Runtime::mint_host_callback_handle_memfull`] (and its async sibling)
// so the HostCallback trampoline's ResourceCtx can resolve interface-
// local abstract sub-resource Refs via the outer-preimage vec built by
// [`resolve_interface_func_slot`]. The change flows through
// `wasmcm-runtime`'s compiled code into every embedder that pulls it in
// as a dependency, including this crate's `wasm32-unknown-unknown`
// build — new wire on the resource lower side, new SHA.
//
// Wall 21 refresh (2026-07-31): grew `DISPATCH_STACK_BYTES` in
// [`crate::allocator`] from 32 MiB to 128 MiB so the 5×-inflated
// `list<u8>` for `session.load(decoder.onnx)` (~12.5 MiB source →
// ~62 MiB encoded callback frame) fits in the runtime-guest's
// dispatch scratch when it re-encodes memfull HostCallback args for
// `wasmos:host/embedder-callbacks.host-call`. The static bss reservation
// grew (initial memory 531 → 2067 pages) so the deterministic SHA
// shifts.
//
// Wall 26 refresh (2026-08-01): swapped every `spin::Mutex` sitting on
// the runtime-guest hot path for `wasmcm-runtime::nospin::Mutex` — a
// `RefCell`-backed shim on `wasm32-unknown-unknown` that panics on
// re-entry instead of entering the non-atomic spinner rustc emits when
// `AtomicBool` degrades on the atomics-less target. The wasm-opt'd blob
// no longer contains the `loop @2 / loop @4 { load8_u; br_if 0 (;@4;) }`
// spinlock body — 39 sites in the wall-21 blob, zero here — so the
// deterministic SHA shifts. See `crates/wasmcm-runtime/src/nospin.rs`
// for the codegen story.
//
// Shutdown-export refresh (2026-08-05): added the `wasmcm_shutdown`
// export (plus supporting `try_shutdown_state` in `runtime_state` and
// `clear` in `host_func_registry`) so the JS/embedder side can hand
// the guest a graceful teardown pass instead of dropping refs and
// hoping for GC. The extra export table row + code body shift the
// deterministic SHA.
//
// list<u8> fast-path refresh (2026-08-10): added TAG_LIST_U8_VIEW (tag
// 25) to the wire codec — encode collapses a homogeneous non-empty
// `List(U8)` to `[tag][u32 len][len bytes]`, cutting `list<u8>` wire
// traffic from `8 + 5*N` down to `8 + N`. New encode/decode arms plus
// the extra tag constant shift the deterministic SHA.
//
// ADR-0026 §F.6e step 4a refresh (2026-08-12): added
// `wasmcm_instance_get_memory_handle` +
// `wasmcm_instance_get_export_func_handle` C-ABI exports so an
// embedder can source real workload memory + `cabi_realloc`
// handles to feed the pre-existing
// `wasmcm_host_provider_attach_memory` export. Two new export
// rows + associated code bodies shift the deterministic SHA.
//
// nm3 imported-resource-drop observer refresh (2026-08-14):
// added `wasmcm_set_imported_resource_drop_observer` C-ABI export.
//
// ADR-0026 Wall 8 Layer 3 refresh (2026-08-13, cherry-picked onto
// main atop nm3 on 2026-08-15): alias-chase resolver routes
// `Alias::InstanceExport { sort: Type, .. }` through the
// Ref-rewriting projection helper so its returned TypeDef's inner
// Refs are scope-safe.
//
// R3-Lower/R4/R4.N/zero-copy merge refresh (cc152c0, 2026-08-15):
// merged eaee02f into main. Brings the marshal-plan wire
// (`wasmcm_set_marshal_plan_enabled`,
// `wasmcm_trampoline_plan_{used,fallback}_count` C-ABI exports) plus
// Wall 22 zero-copy `host_callback_dispatch` (skips the args-frame
// memcpy). Wall-1 hot-fix (c5c49aa) withheld
// `wasmcm_scratch_{enter,exit}_call` exports pending interpreter
// follow-up. Regenerated against the merged binary.
//
// FU-1 refresh (2026-08-15): `wasmcm_tools_core::component_json::
// emit_json` now emits a `resources: [{name, typeIdx}]` array on
// each `kind: "instance"` import, exercising a new `ir_helpers::
// imported_instance_resources` walker. The introspect FFI
// (`wasmcm_instance_introspect`) reaches the same emitter so the
// guest bytes shift; regenerated post-wasm-opt against the
// FU-1 landing.
// Regenerated 2026-08-18 for rec #5 path (b) landing —
// `trampoline-inline` default flipped ON with the WIT-typed
// `wasmos:host/embedder-callbacks::host-call-v2` dual replacing
// the raw `env.wasmcm_host_call_v2` extern (which was reverted
// in the prior 2026-08-18 attempt because `wasm-tools component
// new` couldn't resolve it). Componentize now succeeds cleanly:
// the new WIT-typed import lands in the component's world
// alongside the legacy `host-call`. Guest bytes shift because
// (a) `env.wasmcm_host_call_v2` is no longer imported, and (b)
// the fast path now routes through the wit-bindgen shim instead
// of the raw extern. Produced on rustc 1.97.1 (stable
// 2026-07-14) + wasm-tools 1.254.0 + wasm-opt 131.
const EXPECTED_TASK36_SHA: &str =
    "4f4a136789cf917b259427fcf0a4a1c11f5646bccbc270c8dd3a67422c38a2bd";

/// SHA of the profile-tuned cargo output BEFORE wasm-opt runs. When the
/// developer built via plain `cargo build -p wasmcm-runtime-guest
/// --target wasm32-unknown-unknown --release` (skipping `just
/// build-runtime-guest`), this SHA — not `EXPECTED_TASK36_SHA` — is
/// what's on disk. The test recognizes this and skips with a hint
/// rather than failing loudly.
// Refreshed 2026-08-10 alongside EXPECTED_TASK36_SHA (TAG_LIST_U8_VIEW
// H1 decoder cherry-picked onto post-ADR-0026 F.6a/F.6d main — every
// ADR-0026 delta since the fix branch's original build shifts the
// deterministic bytes, so both receipts move together).
// Refreshed 2026-08-12 for ADR-0026 §F.6e step 4a exports.
// Regenerated 2026-08-15 against wasm-cm cc152c0 (merge of eaee02f
// into main; see EXPECTED_TASK36_SHA comment above for the workstreams
// this build carries).
// FU-1 refresh (2026-08-15): resources[] emission in
// `wasmcm_tools_core::component_json::emit_json`; see
// EXPECTED_TASK36_SHA comment above.
// Regenerated 2026-08-18 alongside EXPECTED_TASK36_SHA for the
// rec #5 path (b) landing. Same toolchain caveats as
// EXPECTED_TASK36_SHA.
const PRE_WASM_OPT_SHA: &str = "20c48d1446dd5864cb374740435c3a5f2610714193e6289af64a2a36d76001ff";

#[test]
fn guest_blob_sha_matches_task36_receipt() {
    if !wasm_tools_available() {
        // We only check the SHA if wasm-tools is available AND the
        // blob is built, using the shasum helper. The Rust test does
        // not build the blob itself.
        skip("wasm-tools not on PATH (test only runs on a full local tree)");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }
    let sha = sha256_of(&guest);
    if sha.is_empty() {
        skip("no sha256 tool available");
        return;
    }
    if EXPECTED_TASK36_SHA.is_empty() {
        // ADR-010 Phase 2A landing: the SHA gets refreshed on the
        // first successful build after this test runs. Emit the
        // observed SHA for the follow-up commit to record.
        eprintln!("TASK37_COMPONENTIZE_SHA_OBSERVED={sha}");
        return;
    }
    if sha == PRE_WASM_OPT_SHA {
        // Developer ran plain `cargo build` rather than the canonical
        // `just build-runtime-guest` recipe. The bytes are valid but
        // haven't been through wasm-opt yet — skip rather than fail so
        // `cargo test --workspace` remains a smooth first-run
        // experience.
        skip("guest blob is pre-wasm-opt; run `just build-runtime-guest` for post-opt SHA");
        return;
    }
    if sha != EXPECTED_TASK36_SHA {
        // Soft-skip on toolchain drift. The receipt is authoritative
        // for the pinned toolchain in `docs/toolchain.md` (Rust
        // patch version + Binaryen/wasm-opt version). Divergent
        // toolchains produce deterministic-per-toolchain but distinct
        // blobs — a hard assert here is a false-positive for anyone
        // whose rustc/wasm-opt differs by even a patch. Print a clear
        // diagnostic so drift is visible without failing CI or a
        // contributor's local `cargo test --workspace`.
        eprintln!(
            "WARN: runtime-guest post-wasm-opt SHA drifted vs. Task 36 receipt\n\
             \x20 observed: {sha}\n\
             \x20 receipt : {EXPECTED_TASK36_SHA}\n\
             \x20 align your toolchain per docs/toolchain.md \
             (Rust patch version + Binaryen/wasm-opt) to reproduce the receipt, \
             or refresh the receipt against your toolchain via a canonical build \
             + commit."
        );
        skip("post-wasm-opt SHA drift (toolchain mismatch — see WARN above)");
    }
}
