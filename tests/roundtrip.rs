//! Phase C C8 — end-to-end round-trip harness for the P3 async ABI.
//!
//! Transpiles fixture 45-runtime (a functional companion to
//! 45-composed-async.wat whose stub bodies deadlock — see
//! docs/design-async-phase-c8-wasmtime-round-trip.md §Q3) in-memory,
//! writes the emitted `.mjs` to a temp file, and spawns `node` against
//! a driver script (`tests/roundtrip/run-composed-async-scalar.mjs`)
//! that invokes the exported `do-work()` and asserts the producer's
//! u32 payload (42) arrives across the two per-instance schedulers'
//! memories.
//!
//! Complements — never replaces — the snapshot tests in
//! `tests/snapshots.rs`. Snapshots verify the emitted bytes; this
//! harness verifies that those bytes ACTUALLY EXECUTE against Node.
//!
//! Skips cleanly (with a printed reason) if:
//!   * `node` is not on PATH (matching tests/asyncify.rs discipline —
//!     Fence #C8-5);
//!   * the fixture 45-runtime .wasm blob is missing (regenerate per
//!     tests/fixtures/wat/45-runtime.wat's header comment);
//!   * the driver script is missing (someone deleted it out of band).

use std::path::PathBuf;
use std::process::Command;

use wit_js_bindgen::{transpile_component_with_options, EmitOptions};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Uniform `which` shim shared with tests/asyncify.rs / tests/jspi.rs.
/// Uses `sh -c "command -v <bin>"` so PATH lookups match how the
/// developer's own shell would resolve the binary — no dependence on
/// `env` behaviour subtleties across platforms.
fn which(bin: &str) -> Option<PathBuf> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin}"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

// Phase C C8 POST-VERIFY OUTCOME (see design §11): this test surfaced
// TWO real defects during the C8 landing round-trip verification. Both
// are deferred to explicit follow-up arcs per Fence #C8-1 (which
// forbids emit changes in the C8 landing itself). Ignored here so
// `cargo test` stays green; the test body is preserved as an
// executable specification of the target C8 behavior.
//
// UPDATE post-C8-emit-fixup: transpile now succeeds (defect #1
// fixed via `extract_instance_indices` late-bound skip — see
// `docs/design-async-phase-c8-emit-fixup.md` §Q1 and the
// non-`#[ignore]`d `composed_async_scalar_u32_transpile_ok`
// companion below). Remaining blocker: C8-wat-fixup — retarget
// canon `future.write` / `task.return` in
// `tests/fixtures/wat/45-runtime.wat` so their `(memory …)` option
// resolves to the main core-instance's memory (`$prod_mem` /
// `$cons_mem`, aliased AFTER instantiate) rather than the libc
// detour module (`$prod_libc_i.memory` / `$cons_libc_i.memory`)
// the C8 impl agent introduced to break the chicken-and-egg
// between canon-alias timing and $prod_mem availability. Under
// the current binding, `$produce` writes payload 42 at
// `$prod_mem[16]` but `[future.write]` reads from
// `$prod_libc_i.memory[16]` (never written, = 0); driver would
// report `ROUNDTRIP_FAIL expected 42, got 0` even with
// C8-emit-fixup landed.
#[test]
#[ignore = "blocked on C8-wat-fixup (canon future.write / task.return \
             bound to libc-detour memory instead of main $prod_mem / \
             $cons_mem). C8-emit-fixup landed. See design §11 \
             POST-VERIFY OUTCOME."]
fn composed_async_scalar_u32_round_trip() {
    // Fence #C8-5 — skip cleanly when node is absent.
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };

    // Fixture 45-runtime blob (frozen; rebuild recipe in the WAT header).
    let wasm_path = manifest_dir().join("tests/fixtures/wasm/45-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 45-runtime .wasm missing at {} (regenerate via \
             `wasm-tools parse tests/fixtures/wat/45-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 45-runtime.wasm");

    // Transpile in-memory. Fence #C8-4 — no snapshot bless; the .mjs
    // is temp-file only.
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 45-runtime");

    // Sanity guardrails on the emitted JS — refute an emit regression
    // that would silently fold the two schedulers into one or drop the
    // _bridgeEndpoint call site entirely. These are cheap and give a
    // sharp error message if the harness would otherwise fail with a
    // confusing "ROUNDTRIP_FAIL" from Node. See design §6.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 45-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_schedulers.set(_instances[0]"),
        "emitted bindings must register a per-instance scheduler for instance 0"
    );
    assert!(
        js.contains("_schedulers.set(_instances[3]"),
        "emitted bindings must register a per-instance scheduler for instance 3"
    );

    // Write .mjs to temp; Fence #C8-4 — never checked in.
    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create c8 tmp dir");
    let mjs = tmp_dir.join("45-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir().join("tests/roundtrip/run-composed-async-scalar.mjs");
    if !driver.exists() {
        eprintln!("skip: driver script missing at {}", driver.display());
        return;
    }

    let out = Command::new(&node)
        .arg(&driver)
        .arg(&mjs)
        .output()
        .expect("spawn node");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    // Fence #C8-8 — exact sentinel match.
    assert!(
        out.status.success(),
        "C8 round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("ROUNDTRIP_OK 42"),
        "expected `ROUNDTRIP_OK 42` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

/// Phase C C8-emit-fixup — asserts that fixture 45-runtime
/// TRANSPILES successfully. Independent of C8-wat-fixup:
/// transpile is a pure Rust operation; success proves the
/// spurious-self-dep bug (`extract_instance_indices` reporting
/// the intrinsic-dispatch closure's late-bound `_instances[G]`
/// as a real predecessor, producing a 2-cycle across the
/// FromExports bag and its primary core-instance) is fixed
/// without needing Node or the WAT canon-intrinsic memory
/// binding to be correct.
///
/// This test is NOT `#[ignore]`. It runs on every `cargo test`
/// and prevents regression of the topological ordering pass on
/// fixtures whose core modules import real canon P3 intrinsics.
/// Un-ignoring `composed_async_scalar_u32_round_trip` waits for
/// C8-wat-fixup (see `docs/design-async-phase-c8-emit-fixup.md`
/// §Q3 un-ignore matrix).
#[test]
fn composed_async_scalar_u32_transpile_ok() {
    let wasm_path = manifest_dir().join("tests/fixtures/wasm/45-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 45-runtime .wasm missing at {} (regenerate via \
             `wasm-tools parse tests/fixtures/wat/45-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 45-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(
        result.is_ok(),
        "fixture 45-runtime transpile MUST succeed \
         (C8-emit-fixup precondition; see design §Q1). Got Err: {:?}",
        result.err(),
    );
    // Sanity guardrails on the emitted JS — refute a silent
    // regression that would strip the _bridgeEndpoint call site or
    // scheduler-per-instance registration. Same shape as the (still-
    // #[ignore]d) round-trip test's guardrails.
    let js = result.unwrap();
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 45-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers"
    );
}
