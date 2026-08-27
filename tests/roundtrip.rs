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
// THREE real defects during the C8 landing round-trip verification.
// TWO have been fixed in explicit follow-up arcs; the THIRD was
// surfaced only when the first two landed and the test was un-ignored
// during the merge of C8-emit-fixup + C8-wat-fixup:
//
//   * C8-emit-fixup (defect #1) — extract_instance_indices at
//     src/emit/transpile.rs:4961 now skips `_instances[G]` references
//     immediately preceded by the literal `_lookupScheduler(_schedulers, `
//     — the late-bound intrinsic-dispatch closure body. Removes the
//     spurious 2-cycle that panicked topological_reorder_emission
//     with "cyclic dependency in core-instance graph — placed 2 of 7
//     nodes". LANDED. See `docs/design-async-phase-c8-emit-fixup.md`.
//   * C8-wat-fixup (defect #2) — canon `future.write` / `task.return`
//     / `lower(async)` in `tests/fixtures/wat/45-runtime.wat` now
//     bind to the shared `$prod_mem` / `$cons_mem` aliased from per-
//     component memory-host modules (WASI-standard imported-memory
//     pattern), rather than the libc-detour that decoupled the guest's
//     memory from the intrinsic's memory. LANDED. See
//     `docs/design-async-phase-c8-wat-fixup.md`.
//   * C8-runtime-fixup-1 (defect #3) — RUNTIME: emitted .mjs throws
//     `SyntaxError: Cannot convert 1,2 to a BigInt` inside
//     Scheduler.callAsyncExport when the round-trip actually executes.
//     Root cause: something in the async intrinsic dispatch or [future.new]
//     packed-i64 unpacking passes an array (rendered as "1,2" via
//     toString) to BigInt() where a scalar was expected. Surfaced only
//     under real Node execution — snapshot tests never exercise
//     runtime evaluation. DEFERRED to a follow-up arc.
//
// Un-ignored transiently at the C8-emit-fixup + C8-wat-fixup merge to
// verify defects #1 and #2 fixed; re-ignored here pending defect #3's
// follow-up landing. The transpile-ok companion test
// (`composed_async_scalar_u32_transpile_ok`) continues to prove
// defect #1's fix independently, and the WAT source file itself
// documents defect #2's resolution.
#[test]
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
    // Layout-independent guardrail: at least TWO per-instance scheduler
    // registrations must appear (one per component instance). The specific
    // numeric indices (originally hardcoded 0 and 3) shift with the C8-wat-
    // fixup imported-memory pattern; asserting on count rather than specific
    // indices makes the harness robust to future WAT structural changes.
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers (one per component); \
         got {scheduler_set_count} — snap of {} bytes",
        js.len()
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
/// Un-ignoring `composed_async_scalar_u32_round_trip` was completed
/// via C8-wat-fixup + the C8-runtime-fixup-{1,2,...} cascade (see
/// `docs/design-async-phase-c8-emit-fixup.md` §Q3 un-ignore matrix).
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
    // scheduler-per-instance registration. Same shape as the
    // (formerly #[ignore]d, now live) round-trip test's guardrails.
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

// Phase C C8-stacking-a POST-VERIFY OUTCOME (see design §11): both new
// tests originally shared the C8 round-trip's blocker on C8-runtime-fixup-1.
// The transpile-ok sibling runs unconditionally and locks:
//   * imported-memory core-instance topology is compatible with
//     the C8-emit-fixup topological pass (fresh coverage — the
//     C6g Layer-1 tests anchor only on the stub 46 fixture);
//   * RecordPod elemDesc emission (C6g/C6i arms) survives the
//     runtime WAT's additional memory-host modules.
// The round-trip sibling was previously #[ignore]d pending C8-runtime-fixup-1;
// that arc (and its C8-runtime-fixup-2 follow-on) landed and both tests
// (scalar + POD-aggregate) were un-ignored atomically since they shared the
// blocker.

#[test]
fn composed_async_record_pod_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 46-composed-async-record-pod-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 46-runtime");

    // Layout-independent guardrails — same shape as scalar sibling.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 46-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_copyBytes(m, src, m, dst, 8)"),
        "emitted 46-runtime bindings must contain the POD-aggregate 8-byte \
         _copyBytes closure (got {} bytes)",
        js.len()
    );
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; \
         got {scheduler_set_count}"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-stacking-a-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("46-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir()
        .join("tests/roundtrip/run-composed-async-record-pod.mjs");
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
    assert!(
        out.status.success(),
        "C8-stacking-a round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("ROUNDTRIP_OK 42,100"),
        "expected `ROUNDTRIP_OK 42,100` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

/// Non-ignored: proves fixture 46-runtime TRANSPILES successfully.
/// Independent proof that the imported-memory topology + POD-aggregate
/// elemDesc emission is compatible with C8-emit-fixup's topological
/// pass and C6g/C6i's elemDesc arms.
#[test]
fn composed_async_record_pod_transpile_ok() {
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 46-composed-async-record-pod-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(
        result.is_ok(),
        "fixture 46-runtime transpile MUST succeed (C8-emit-fixup + \
         C6g/C6i precondition). Got Err: {:?}",
        result.err()
    );
    let js = result.unwrap();
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 46-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_copyBytes(m, src, m, dst, 8)"),
        "emitted 46-runtime bindings must contain the POD-aggregate 8-byte \
         _copyBytes copy closure"
    );
    assert!(
        js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers"
    );
}

// Phase C C8-stacking-b: 12-byte POD-aggregate (tuple<u32,u32,u32>)
// sibling of the 46-runtime pair. First runtime fixture where the
// C6i-guarded elemDesc.size diverges from the `?? 8` fallback in
// _bridgeEndpoint (allocates 12 bytes instead of 8; copies 12 bytes
// instead of 8). The round-trip sibling was previously #[ignore]d
// pending Task #45 (C8-runtime-fixup-2), which resolved the
// `task.return in state 0` defect surfaced after C8-runtime-fixup-1
// resolved the BigInt defect; that arc un-ignored all three round-trip
// tests (scalar + 8-byte POD + 12-byte POD) atomically since they
// shared the blocker.

#[test]
fn composed_async_record_12_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 47-composed-async-record-12-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 47-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 47-runtime");

    // Layout-independent guardrails — mirror 46-runtime with byte-width bump.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 47-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_copyBytes(m, src, m, dst, 12)"),
        "emitted 47-runtime bindings must contain the 12-byte POD-aggregate \
         _copyBytes closure (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("size: 12, align: 4"),
        "emitted 47-runtime bindings must carry the C6i dynamic-scratch elemDesc \
         `size: 12, align: 4`"
    );
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; \
         got {scheduler_set_count}"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-stacking-b-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("47-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir()
        .join("tests/roundtrip/run-composed-async-record-12.mjs");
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
    assert!(
        out.status.success(),
        "C8-stacking-b round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("ROUNDTRIP_OK 42,100,7"),
        "expected `ROUNDTRIP_OK 42,100,7` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

/// Non-ignored: proves fixture 47-runtime TRANSPILES successfully.
/// Independent proof that the imported-memory topology + 12-byte
/// POD-aggregate elemDesc emission is compatible with C8-emit-fixup's
/// topological pass and C6g/C6i's elemDesc arms — the FIRST fixture
/// where C6i dynamic-scratch diverges from the `?? 8` fallback.
#[test]
fn composed_async_record_12_transpile_ok() {
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 47-composed-async-record-12-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 47-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(
        result.is_ok(),
        "fixture 47-runtime transpile MUST succeed (C8-emit-fixup + \
         C6g/C6i + imported-memory precondition). Got Err: {:?}",
        result.err()
    );
    let js = result.unwrap();
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 47-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_copyBytes(m, src, m, dst, 12)"),
        "emitted 47-runtime bindings must contain the 12-byte _copyBytes copy closure"
    );
    assert!(
        js.contains("size: 12, align: 4"),
        "emitted 47-runtime bindings must carry the C6i dynamic-scratch elemDesc \
         `size: 12, align: 4`"
    );
    assert!(
        js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers"
    );
}

// Phase C C8-runtime-fixup-9 — String round-trip. First fixture where
// the `_liftFuture` bridged-endpoint fallback path (landed in fixup-8)
// actually executes end-to-end with a pointer-carrying payload — the
// `deserialize` closure emitted for `WitPrimType::String` (replaces
// fixup-8's fail-loud throw stub) is what lifts the `(ptr, len)`
// header at the scheduler's scratch offset into a JS string. Fixture
// 48-composed-async-string-runtime's producer WAT writes ASCII `"hello"`
// into its own memory + hands it across the bridge; the JS driver
// asserts the resolved payload equals `"hello"` AND that the fallback
// counter (Q4 permanent instrumentation) fired at least once — refuting
// a silent regression where the fast _futureTable path would mask the
// entire lift arm from coverage.
//
// See docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point D +
// §8 (fixture activation plan) + §12 (BRANCH-A landing acceptance).
#[test]
fn composed_async_string_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/48-composed-async-string-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 48-composed-async-string-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/48-composed-async-string-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 48-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 48-runtime");

    // Layout-independent guardrails — mirror the scalar/record siblings.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 48-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("deserialize: (m, ptr) => _liftString(m, ptr)"),
        "emitted 48-runtime bindings must carry the fixup-9 String \
         `deserialize: (m, ptr) => _liftString(m, ptr)` arm"
    );
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; \
         got {scheduler_set_count}"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-fixup-9-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("48-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir()
        .join("tests/roundtrip/run-composed-async-string.mjs");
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
    assert!(
        out.status.success(),
        "C8-runtime-fixup-9 round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("ROUNDTRIP_OK hello"),
        "expected `ROUNDTRIP_OK hello` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

// Batch 20 dual-table-migration — end-to-end message-fidelity round-
// trip harness (design §7 Option A / §9 Q8=YES). Instantiates the
// single-component fixture 4A-error-context-runtime, invokes the
// exported async `try-error()`, and asserts the resolved
// `ErrorContext.message` equals the guest-supplied UTF-8 body
// "batch 20 message". Load-bearing refutation of the pre-migration
// message-lossy soft fallback (Finding-2) at execution time —
// snapshot-only fixtures 44 / 49 / 50 / 51 / 52 could not surface
// the defect without a real guest exercising `[error-context.new]`.
//
// Not `#[ignore]` — runs in the standard suite. Skips cleanly when
// `node` is absent (Fence #C8-5) or the .wasm blob is missing
// (regenerate via the WAT header recipe).
#[test]
fn error_context_runtime_message_fidelity() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/4A-error-context-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 4A-error-context-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/4A-error-context-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 4A-error-context-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 4A-error-context-runtime");

    // Layout-independent guardrails — refute an emit regression that
    // would drop the ErrorContext-arm lift or leak the removed
    // `_errCtxRefcountTable` symbol back into the emitted bindings.
    assert!(
        js.contains("(values) => _liftErrorContext(values[0])"),
        "emitted 4A-error-context-runtime bindings must carry the \
         `_liftErrorContext(values[0])` lift callback for the async \
         error-context return arm (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_errCtxTable.get(handle).instance"),
        "emitted bindings must carry the unified `_errCtxTable.get(handle).instance` \
         lift (batch 20 dual-table-migration)"
    );
    assert!(
        !js.contains("_errCtxRefcountTable = _makeHandleTable"),
        "batch 20 dual-table-migration regressed: pre-migration \
         `_errCtxRefcountTable` declaration re-surfaced in emitted 4A-error-context-runtime"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-batch20-dual-table-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("4A-error-context-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir()
        .join("tests/roundtrip/run-error-context-runtime.mjs");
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
    assert!(
        out.status.success(),
        "batch 20 dual-table-migration round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains("ROUNDTRIP_OK batch 20 message"),
        "expected `ROUNDTRIP_OK batch 20 message` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

// Phase C C8-runtime-fixup-11 — end-to-end round-trip harness for
// fixture 49-composed-async-list-handle-string-runtime, the FIRST
// fixture that exercises the bridge-pump list-of-handle-tuple cross-
// mint path over a `list<tuple<own<T>, string>>` payload. Pre-inserts
// a host T resource via `_hostResources.insertT({})` (which now
// dual-populates both `_ht_root_iface_host__T` AND
// `_rt_root_iface_host__T` at handle 1 per fixup-11 Touch-point A),
// invokes `do-work()`, and asserts the lifted `[[1,"hi"]]` shape.
//
// Refutes: the pre-fixup-11 defect where `insertT(inst)` populated
// only `_ht_` and the pump's `_translateHandle` threw
// "resource handle 1 not present in scope 0" on the first per-element
// cross-mint (design §4 execution trace).
//
// Not `#[ignore]` — runs in the standard suite. Skips cleanly when
// `node` is absent (Fence #C8-5) or the .wasm blob is missing.
//
// See docs/design-async-phase-c8-runtime-fixup-11.md §5 Touch-point D
// + §12 acceptance.
#[test]
fn composed_async_list_handle_string_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/49-composed-async-list-handle-string-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 49-composed-async-list-handle-string-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 49-composed-async-list-handle-string-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 49-composed-async-list-handle-string-runtime");

    // Layout-independent guardrails. The bridge-pump call site and
    // the fixup-9 LOHST deserialize arm both remain load-bearing;
    // the fixup-11 dual-insert `_rscTableCreateOwn(_rt_..., ...)` is
    // the widening this arc adds.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 49-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,"),
        "emitted 49-runtime bindings must carry the fixup-9 LOHST \
         `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, ...)` arm"
    );
    assert!(
        js.contains("_rscTableCreateOwn(_rt_root_iface_host__T, _hh);"),
        "emitted 49-runtime bindings must carry the fixup-11 dual-insert \
         `_rscTableCreateOwn(_rt_root_iface_host__T, _hh)` in the `_hostResources.insertT` body"
    );
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; \
         got {scheduler_set_count}"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-fixup-11-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("49-composed-async-list-handle-string-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir()
        .join("tests/roundtrip/run-composed-async-list-handle-string-runtime.mjs");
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
    assert!(
        out.status.success(),
        "C8-runtime-fixup-11 round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        stdout.contains(r#"ROUNDTRIP_OK [[1,"hi"]]"#),
        "expected `ROUNDTRIP_OK [[1,\"hi\"]]` sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}
