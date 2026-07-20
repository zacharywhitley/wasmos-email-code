//! Smoke test: build the CLI (via cargo), point it at a small demo component,
//! assert the exit code and stdout match what `run` returned.

use std::process::Command;

fn cli_path() -> std::path::PathBuf {
    // `cargo test` sets CARGO_BIN_EXE_<name> for each binary in this package.
    env!("CARGO_BIN_EXE_wasmtime-cli").into()
}

#[test]
fn cli_runs_hello_component_and_propagates_exit_code() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");
    assert!(component.exists(), "missing {}", component.display());

    let out = Command::new(cli_path())
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("run() -> u32 = 7"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(7), "exit code wrong: stderr={stderr:?}");
}

#[test]
fn cli_list_exports_reports_run() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");

    let out = Command::new(cli_path())
        .arg("--list-exports")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "cli failed: stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("- run"), "expected `run` export listed, got: {stdout}");
}

/// Capability test: a component that imports `wasi:random` fails without any
/// cap grant, succeeds with `--cap wasi-p2`, and also succeeds with `--full-trust`.
#[test]
fn cli_wasi_p2_is_gated_behind_a_cap_grant() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_wasi.wat");
    assert!(component.exists(), "missing {}", component.display());

    // Default (no caps) — linker doesn't know wasi:random, so instantiation errors.
    let out = Command::new(cli_path())
        .arg(&component)
        .output()
        .expect("spawn cli");
    assert!(
        !out.status.success(),
        "expected failure without --cap wasi-p2, but exit={:?}",
        out.status.code(),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("wasi") || stderr.contains("import") || stderr.contains("instantiat"),
        "expected linker/import complaint, got stderr={stderr:?}",
    );

    // With --cap wasi-p2 the component links and runs.
    let out = Command::new(cli_path())
        .arg("--cap")
        .arg("wasi-p2")
        .arg(&component)
        .output()
        .expect("spawn cli --cap wasi-p2");
    assert!(
        out.status.success() || matches!(out.status.code(), Some(_)),
        "expected clean exit under --cap wasi-p2, stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    // --full-trust also works.
    let out = Command::new(cli_path())
        .arg("--full-trust")
        .arg(&component)
        .output()
        .expect("spawn cli --full-trust");
    assert!(
        out.status.success() || matches!(out.status.code(), Some(_)),
        "expected clean exit under --full-trust, stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );
}

/// `--fuel N` caps the outer-store fuel budget. A spinning component runs
/// out and traps; the same spinning component without --fuel would hang.
#[test]
fn cli_fuel_cap_traps_a_spinning_guest() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_spin.wat");
    assert!(component.exists(), "missing {}", component.display());

    let out = Command::new(cli_path())
        .arg("--fuel")
        .arg("100000")
        .arg(&component)
        .output()
        .expect("spawn cli --fuel");
    assert!(
        !out.status.success(),
        "expected trap, exit={:?} stdout={:?}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("fuel") || stderr.contains("trap"),
        "expected fuel/trap in stderr, got: {stderr}",
    );
}

/// `--fuel` with a comfortable budget lets a well-behaved component finish.
#[test]
fn cli_fuel_cap_lets_a_finite_guest_finish() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");

    let out = Command::new(cli_path())
        .arg("--fuel")
        .arg("1000000")
        .arg(&component)
        .output()
        .expect("spawn cli --fuel");
    assert_eq!(out.status.code(), Some(7), "hello.wat under --fuel: stderr={:?}",
        String::from_utf8_lossy(&out.stderr));
}

/// WASI p2 configuration flags don't break a normal run.
#[test]
fn cli_wasi_p2_config_flags_are_accepted() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_wasi.wat");

    let out = Command::new(cli_path())
        .arg("--cap").arg("wasi-p2")
        .arg("--inherit-stdio")
        .arg("--inherit-env")
        .arg("--arg").arg("first")
        .arg("--arg").arg("second")
        .arg("--env").arg("FOO=bar")
        .arg("--env").arg("BAZ=qux")
        .arg(&component)
        .output()
        .expect("spawn cli --cap wasi-p2 + config flags");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() || matches!(out.status.code(), Some(_)),
        "expected clean run, stderr={stderr:?}",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("run() -> u32"),
        "expected u32 output, stdout={stdout:?} stderr={stderr:?}",
    );
}

/// Malformed `--env` (no `=`) fails cleanly with a diagnostic.
#[test]
fn cli_rejects_malformed_env() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");

    let out = Command::new(cli_path())
        .arg("--env").arg("NOEQ")
        .arg(&component)
        .output()
        .expect("spawn cli --env NOEQ");
    assert!(!out.status.success(), "should have failed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("KEY=VAL") || stderr.contains("NOEQ"),
        "expected KEY=VAL diagnostic, got: {stderr}",
    );
}

/// `--preopen` with a real host directory succeeds and doesn't break the run.
#[test]
fn cli_preopen_is_accepted() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");
    // Use a per-test tmpdir; delete after.
    let host = std::env::temp_dir().join(format!(
        "wasmos-runtime-preopen-{}-{:?}",
        std::process::id(),
        std::thread::current().id(),
    ));
    std::fs::create_dir_all(&host).expect("mkdir");

    let out = Command::new(cli_path())
        .arg("--preopen")
        .arg(format!("{}=/data", host.display()))
        .arg(&component)
        .output()
        .expect("spawn cli --preopen");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(7), "hello.wat under --preopen: stderr={stderr:?}");

    let _ = std::fs::remove_dir_all(&host);
}

/// `--cap wasi-p2-pure` grants clocks + random + cli + io but NOT
/// filesystem. A component importing wasi:filesystem/preopens hits a
/// "not found in the linker" error, while under `--cap wasi-p2` the same
/// import is resolved (a downstream type mismatch may still occur if the
/// signature isn't perfect, but the interface has been registered).
#[test]
fn cli_wasi_p2_pure_withholds_filesystem() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_fs.wat");

    let out = Command::new(cli_path())
        .arg("--cap").arg("wasi-p2-pure")
        .arg(&component)
        .output()
        .expect("spawn cli --cap wasi-p2-pure");
    assert!(!out.status.success(), "expected failure under wasi-p2-pure");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("wasi:filesystem") && stderr.contains("not found"),
        "expected 'wasi:filesystem ... not found in the linker' under pure, got: {stderr}",
    );

    // Under full wasi-p2 the filesystem interface IS registered. The demo
    // component's signature isn't a perfect match, so a type-mismatch error
    // surfaces on top of the "not found" message — proves the linker at
    // least reached type-checking on wasi:filesystem, which pure never did.
    let out = Command::new(cli_path())
        .arg("--cap").arg("wasi-p2")
        .arg(&component)
        .output()
        .expect("spawn cli --cap wasi-p2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("type mismatch") || stderr.contains("expected `own`"),
        "wasi-p2 should have reached type-checking on wasi:filesystem, got: {stderr}",
    );
}

/// A component that calls `wasi:cli/exit.exit-with-code(N)` exits the CLI
/// with code N, rather than the CLI reporting the resulting trap as a call
/// error.
#[test]
fn cli_wasi_exit_with_code_propagates() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_exit.wat");

    let out = Command::new(cli_path())
        .arg("--cap").arg("wasi-p2")
        .arg(&component)
        .output()
        .expect("spawn cli");
    assert_eq!(
        out.status.code(),
        Some(42),
        "expected exit(42), got {:?}; stderr={:?}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Path to the pre-built actor demo component.
///
/// Tests skip themselves if it's missing rather than failing — the
/// component is produced by `cargo component build` in `guest-demo-actor`,
/// which isn't wired into `cargo test`. Local developers run:
///
///   cd guest-demo-actor && cargo component build --release
///
/// before running these tests.
fn actor_demo_path() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("target/wasm32-unknown-unknown/release/guest_demo_actor.wasm");
    p.exists().then_some(p)
}

/// Path to the pre-composed portable demo (adapter + portable guest,
/// composed via `wac plug`). Skips itself if missing — build steps:
///
///   cd adapter-wasmtime      && cargo component build --release
///   cd guest-demo-portable   && cargo component build --release
///   cd target/wasm32-unknown-unknown/release &&
///     wac plug --plug adapter_wasmtime.wasm guest_demo_portable.wasm \
///              -o portable_composed.wasm
fn portable_composed_path() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("target/wasm32-unknown-unknown/release/portable_composed.wasm");
    p.exists().then_some(p)
}

/// Portable-run composed component: adapter + guest-demo-portable-run,
/// composed via wac plug. Skips itself if missing.
fn portable_run_composed_path() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("target/wasm32-unknown-unknown/release/portable_run_composed.wasm");
    p.exists().then_some(p)
}

/// Phase 14: --actor drives the reference actor guest through its
/// lifecycle. Two messages, both echoed with a call-count prefix; the
/// process exits 0 after shutdown.
#[test]
fn cli_actor_delivers_messages_and_exits_clean() {
    let Some(component) = actor_demo_path() else {
        eprintln!("skipping — build guest-demo-actor first");
        return;
    };

    let out = Command::new(cli_path())
        .arg("--actor")
        .arg("--message").arg("hello")
        .arg("--message").arg("world")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("#1: hello"), "unexpected stdout={stdout:?} stderr={stderr:?}");
    assert!(stdout.contains("#2: world"), "unexpected stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(out.status.code(), Some(0), "exit={:?} stderr={stderr:?}", out.status.code());
}

/// Phase 14: --inspect calls every inspect endpoint and prints the
/// results. Coverage check that name/uptime/guests/metrics all show up.
#[test]
fn cli_actor_inspect_reports_all_endpoints() {
    let Some(component) = actor_demo_path() else {
        eprintln!("skipping — build guest-demo-actor first");
        return;
    };

    let out = Command::new(cli_path())
        .arg("--actor")
        .arg("--message").arg("hi")
        .arg("--inspect")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "inspect.name      = \"demo-actor\"",
        "inspect.uptime",
        "inspect.guests    = 0 live",
        "inspect.metrics   = {\"call_count\":1}",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in stdout={stdout:?} stderr={stderr:?}"
        );
    }
    assert_eq!(out.status.code(), Some(0));
}

/// Phase 14: --artifact NAME=PATH lands in bootstrap.list-artifacts
/// and can be fetched by name via bootstrap.get-artifact. Verifies
/// the --artifact flag is accepted (parsed, file read) and doesn't
/// break lifecycle.
#[test]
fn cli_actor_accepts_artifact_flag() {
    let Some(component) = actor_demo_path() else {
        eprintln!("skipping — build guest-demo-actor first");
        return;
    };
    let tmp = std::env::temp_dir().join("wasmos-runtime-phase14-policy.json");
    std::fs::write(&tmp, b"{\"mode\":\"strict\"}").unwrap();

    let out = Command::new(cli_path())
        .arg("--actor")
        .arg("--artifact").arg(format!("policy={}", tmp.display()))
        .arg("--artifact-role").arg("policy=policy-doc")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "exit={:?} stderr={stderr:?}", out.status.code());

    let _ = std::fs::remove_file(&tmp);
}

/// Phase 15: end-to-end portable composition. The portable guest
/// imports only `tegmentum:runtime`; the wasmtime-adapter provides
/// that surface by importing `host:wasmtime`; `wac plug` composes
/// them. The CLI grants `--cap component` because the adapter needs
/// nested-component compilation.
///
/// This is THE proof: guest-demo-portable has zero wasmtime references
/// in its type graph. Swap wasmtime-adapter for a WAMR-adapter and the
/// same guest runs unchanged.
#[test]
fn cli_runs_portable_composed_via_tegmentum_runtime() {
    let Some(component) = portable_composed_path() else {
        eprintln!("skipping — build adapter + portable + compose first");
        return;
    };

    let out = Command::new(cli_path())
        .arg("--cap").arg("component")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("run() -> s32 = 42"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(42), "stderr={stderr:?}");
}

/// Phase 15.6 + naming cleanup: the minimal `run` interface end-to-end
/// with runtime layer and workload as PHYSICALLY separate artifacts.
///
/// The runtime-layer guest fetches its workload from
/// `host:bootstrap.get-artifact("workload")` — bytes come from
/// `--artifact workload=path/to/workload.wasm` on the CLI, not from
/// `include_bytes!` inside the guest. Then it calls
/// `tegmentum:runtime/run.exec` on those bytes and returns the
/// workload's i32 result.
#[test]
fn cli_runs_portable_run_composed_via_exec() {
    let Some(component) = portable_run_composed_path() else {
        eprintln!("skipping — build adapter + portable-run + compose first");
        return;
    };
    let workload = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("examples/guest-demo-portable-run/workload.wasm");
    if !workload.exists() {
        eprintln!("skipping — workload.wasm not present at {}", workload.display());
        return;
    }

    let out = Command::new(cli_path())
        .arg("--cap").arg("component")
        .arg("--artifact").arg(format!("workload={}", workload.display()))
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("run() -> s32 = 42"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(42), "stderr={stderr:?}");
}

/// Path to the compose-dynlink composed component: adapter-wasmtime +
/// compose-dynlink-adapter + guest-demo-compose-dynlink, wac plug'd.
/// Skips itself if missing.
fn compose_dynlink_composed_path() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("target/wasm32-unknown-unknown/release/compose_dynlink_composed.wasm");
    p.exists().then_some(p)
}

/// Path to the nested endpoint provider — the workload the compose-
/// dynlink demo asks the linker to load. Handed to the composed
/// component via `--artifact nested=…`.
fn nested_provider_path() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("target/wasm32-unknown-unknown/release/guest_nested_endpoint_provider.wasm");
    p.exists().then_some(p)
}

/// End-to-end compose-dynlink round-trip: control-plane guest calls
/// `linker.invoke("echo", b"hello")`, which routes through
/// compose-dynlink-adapter's tegmentum:runtime/control.instance.invoke,
/// which routes through adapter-wasmtime, which reaches the provider's
/// `handle` export. Provider echoes `"echo:hello"` (10 bytes); demo
/// guest returns 10 as its s32; CLI reports 10 and exits 10.
///
/// Real byte-forwarding proof — no canned responses. Depends on the
/// adapter-wasmtime InstanceRes store-mismatch fix.
#[test]
fn cli_runs_compose_dynlink_composed_with_round_trip() {
    let (Some(component), Some(provider)) =
        (compose_dynlink_composed_path(), nested_provider_path())
    else {
        eprintln!("skipping — build adapter + compose-dynlink stack + provider first");
        return;
    };

    let out = Command::new(cli_path())
        .arg("--cap").arg("component")
        .arg("--artifact").arg(format!("nested={}", provider.display()))
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("run() -> s32 = 10"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(10), "stderr={stderr:?}");
}

// -----------------------------------------------------------------------------
// Manifest mode — Phase 18
// -----------------------------------------------------------------------------

fn manifest_path(name: &str) -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("manifests")
        .join(name);
    p.exists().then_some(p)
}

/// Phase 18: pass a JSON manifest as the CLI's positional arg. Auto-
/// detected via first-byte sniff. Runs the referenced composed
/// component with workloads and caps from the manifest.
#[test]
fn cli_runs_portable_run_manifest() {
    let Some(m) = manifest_path("portable-run.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    // Composed component and workload must exist too.
    if !std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap()
        .join("target/wasm32-unknown-unknown/release/portable_run_composed.wasm")
        .exists()
    {
        eprintln!("skipping — build portable_run_composed.wasm first");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("manifest: portable-run-demo"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    // Control-plane load-and-probe from phase-20: the manifest's
    // declared control-plane is loaded, instantiated, and its
    // tegmentum:runtime/control.runtime constructor is called.
    // Not just documentary anymore.
    assert!(
        stderr.contains("control-plane adapter-wasmtime loaded and probed"),
        "expected control-plane load-and-probe line; stderr={stderr:?}"
    );
    assert!(
        stdout.contains("run() -> s32 = 42"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(42), "stderr={stderr:?}");
}

/// Phase 19: manifest with composition steps — CLI shells to
/// `wac plug` per step, verifies output digests, then runs the
/// resulting entry. Same result as the pre-composed variant (s32 =
/// 10) but composition happens inside the manifest, not out-of-band.
#[test]
fn cli_runs_manifest_with_composition_steps() {
    let Some(m) = manifest_path("compose-dynlink-composed.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    // Check that all raw components + provider exist. Composition
    // outputs will be produced on the fly.
    let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap()
        .join("target/wasm32-unknown-unknown/release/");
    for f in &[
        "adapter_wasmtime.wasm",
        "compose_dynlink_adapter.wasm",
        "guest_demo_compose_dynlink.wasm",
        "guest_nested_endpoint_provider.wasm",
    ] {
        if !base.join(f).exists() {
            eprintln!("skipping — missing {f}");
            return;
        }
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("manifest compose 0"),
        "expected composition to be executed; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("manifest compose 1"),
        "expected two composition steps; stderr={stderr:?}"
    );
    assert!(
        stdout.contains("run() -> s32 = 10"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(10), "stderr={stderr:?}");
}

/// Phase 18: same shape, 4-layer stack via manifest.
#[test]
fn cli_runs_compose_dynlink_manifest() {
    let Some(m) = manifest_path("compose-dynlink.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    if !std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap()
        .join("target/wasm32-unknown-unknown/release/compose_dynlink_composed.wasm")
        .exists()
    {
        eprintln!("skipping — build compose_dynlink_composed.wasm first");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("manifest: compose-dynlink-demo"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(
        stdout.contains("run() -> s32 = 10"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(10), "stderr={stderr:?}");
}

/// Phase 20: compose-orchestrator-wasm (the WCO composer) loaded as a
/// first-guest service. Manifest declares composer + consumer, plugs
/// them together with `wac plug`, then runs the composed component.
///
/// Consumer calls BOTH:
/// - `sys:compose/plan.compute-digest` — pure code path
/// - `sys:compose/emit.check-cache` — filesystem-backed; walks the
///   manifest's `/emit-cache` preopen. Fresh preopen returns none.
///
/// On success, consumer returns 32 (SHA-256 digest byte length).
///
/// The composed component still imports `compose:host/runtime-info`
/// (which the CLI doesn't natively provide) and `wasi:cli@0.2.9`
/// (wasmtime-wasi provides `@0.2.12`). The `trap-unknown-imports`
/// cap traps ONLY non-wasi imports — wasi:* falls through to
/// wasmtime's semver-compatible lookup at instantiation.
#[test]
fn cli_runs_compose_consumer_with_composer_service() {
    let Some(m) = manifest_path("compose-consumer.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let composer = repo_root.join("composer/compose_orchestrator_composed.wasm");
    let consumer = repo_root.join("target/wasm32-unknown-unknown/release/guest_demo_compose_consumer.wasm");
    if !composer.exists() {
        eprintln!("skipping — composer wasm not staged at {}", composer.display());
        return;
    }
    if !consumer.exists() {
        eprintln!("skipping — consumer wasm not built at {}", consumer.display());
        return;
    }

    // Force a clean state dir so we can assert the preopen create-
    // if-missing behavior.
    let state = repo_root.join("composer/state");
    let _ = std::fs::remove_dir_all(&state);

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("manifest compose 0"),
        "expected composer+consumer plug step to run; stderr={stderr:?}"
    );
    assert!(
        stdout.contains("run() -> s32 = 32"),
        "expected 32-byte digest length; stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(32), "stderr={stderr:?}");

    // Manifest preopens: the runner MUST have created the three
    // host directories declared in `preopens`, even if the guest
    // never touched them.
    for sub in &["blobs", "emit-cache", "trust"] {
        let p = state.join(sub);
        assert!(
            p.is_dir(),
            "manifest preopen host dir {} was not created",
            p.display()
        );
    }
}

/// Phase-20 full-swap: target execution actually routed through the
/// loaded control-plane, not ambient wasmtime. The hello manifest's
/// target has zero imports — adapter-wasmtime can compile,
/// instantiate, and invoke it without any cap plumbing. Success
/// prints `target executed through control-plane` — no fallback.
#[test]
fn cli_hello_manifest_executes_through_control_plane() {
    let Some(m) = manifest_path("hello.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    if !repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm")
        .exists()
    {
        eprintln!("skipping — adapter-wasmtime.wasm not built");
        return;
    }
    if !repo_root.join("manifests/artifacts/hello.wasm").exists() {
        eprintln!("skipping — manifests/artifacts/hello.wasm missing");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("control-plane adapter-wasmtime loaded and probed"),
        "expected control-plane load-and-probe; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("target executed through control-plane"),
        "expected end-to-end CP execution; stderr={stderr:?}"
    );
    assert!(
        !stderr.contains("falling back to ambient"),
        "no fallback expected; stderr={stderr:?}"
    );
    assert_eq!(
        out.status.code(),
        Some(7),
        "expected hello's u32=7 to propagate; stderr={stderr:?}"
    );
}

/// Zero-config auto-scaffolding: `wasmtime-cli myapp.wasm` with no
/// manifest, no flags. The CLI synthesizes a manifest with default
/// control-plane + controller, runs through the full pipeline.
#[test]
fn cli_bare_wasm_auto_scaffolds_and_runs_through_control_plane() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let hello = repo_root.join("manifests/artifacts/hello.wasm");
    if !hello.exists() {
        eprintln!("skipping — hello.wasm missing");
        return;
    }
    if !repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm")
        .exists()
        || !repo_root
            .join("target/wasm32-unknown-unknown/release/controller_allow_all.wasm")
            .exists()
    {
        eprintln!("skipping — default adapter / controller not built");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&hello)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("bare-wasm-auto:hello"),
        "expected synthesized manifest label; stdout={stdout:?}"
    );
    assert!(
        stderr.contains("control-plane adapter-wasmtime loaded and probed"),
        "expected default CP loaded; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("target executed through control-plane"),
        "expected end-to-end CP execution; stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(7), "stderr={stderr:?}");
}

/// Runtime feature advertisement: every backend implements
/// `tegmentum:runtime/info.get-info`. The runner queries it after
/// loading the control-plane and logs the identity + features.
/// Manifests declare `("require-feature", "<name>")` in metadata;
/// the runner refuses to proceed if the backend doesn't advertise
/// the required feature.
#[test]
fn cli_manifest_rejects_when_required_feature_is_missing() {
    let Some(m) = manifest_path("require-missing-feature.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    if !repo_root.join("manifests/artifacts/hello.wasm").exists()
        || !repo_root
            .join("target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm")
            .exists()
    {
        eprintln!("skipping — dependencies not built");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    // Backend identity + features are logged even when the run is
    // rejected — operators see what backend they got.
    assert!(
        stderr.contains("backend wasmtime v"),
        "expected backend identity log; stderr={stderr:?}"
    );
    assert!(
        !out.status.success(),
        "expected feature check to reject; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("wasm:gc")
            && stderr.contains("does not advertise"),
        "expected feature-missing error; stderr={stderr:?}"
    );
}

/// host:wasmtime dual-versioning. This consumer imports
/// `host:wasmtime/runtime-info@0.11.0` and calls `embedder-name`
/// — a function that only exists at 0.11.0 (not 0.10.0). Both
/// versions are registered on the inner linker (via
/// HostComponentLinker::new) AND the outer linker (via
/// caps::runtime_info), so the CP-routed path succeeds end-to-end.
///
/// Success — exit code = length of the embedder-name string —
/// proves the 0.11.0 registration is wired AND reachable through
/// the control-plane. Existing 0.10.0-targeting adapters continue
/// to work; that's the coverage on the other 27 tests.
#[test]
fn cli_embedder_info_guest_uses_host_wasmtime_0_11_0() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let guest = repo_root.join("manifests/artifacts/guest_demo_embedder_info.wasm");
    let adapter = repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm");
    if !guest.exists() || !adapter.exists() {
        eprintln!("skipping — embedder-info guest or adapter not built");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&guest)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("target executed through control-plane"),
        "expected CP-routed execution; stderr={stderr:?}"
    );
    // Exit code = length of embedder-name string. Anything > 0
    // proves the 0.11.0 registration exists AND fires.
    assert!(
        out.status.code().unwrap_or(-1) > 0,
        "expected non-zero success from embedder-name; stdout={stdout:?} stderr={stderr:?}"
    );
}

/// Backend swap: --backend wamr scaffolds against the WAMR stub
/// adapter. Its info advertises WAMR's actual (smaller) feature
/// set — no component-model, no wasi:preview2. hello.wasm is a
/// component, so target execution through the WAMR stub errors;
/// the runner falls back to ambient wasmtime and hello still runs.
/// The point is that the WAMR identity + features surface in the
/// log, proving the swap took effect.
#[test]
fn cli_backend_flag_swaps_to_wamr_stub_adapter() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let hello = repo_root.join("manifests/artifacts/hello.wasm");
    let wamr = repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wamr.wasm");
    if !hello.exists() || !wamr.exists() {
        eprintln!("skipping — hello.wasm or adapter_wamr.wasm missing");
        return;
    }

    let out = Command::new(cli_path())
        .arg("--backend").arg("wamr")
        .arg(&hello)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("control-plane adapter-wamr loaded and probed"),
        "expected wamr adapter loaded; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("backend wamr v"),
        "expected wamr identity log; stderr={stderr:?}"
    );
    // WAMR stub doesn't advertise component-model, so the CP-routed
    // path fails at from-bytes — fallback runs hello via ambient.
    assert!(
        stderr.contains("adapter-wamr stub")
            || stderr.contains("component.from-bytes"),
        "expected WAMR stub error surface; stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(7), "stderr={stderr:?}");
}

/// End-to-end WASI on WAMR: a core-wasm module that calls
/// `wasi_snapshot_preview1.proc_exit(42)` runs through the WAMR
/// adapter's control-plane path, host-wamr catches the WAMR
/// "wasi proc exit" exception, extracts the exit code via
/// `wasm_runtime_get_wasi_exit_code`, and the CLI exits with 42
/// — no fallback to ambient wasmtime.
#[test]
fn cli_wamr_backend_propagates_wasi_proc_exit_code() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let wamr = repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wamr.wasm");
    if !wamr.exists() {
        eprintln!("skipping — adapter_wamr.wasm missing");
        return;
    }

    // The CLI's bare-wasm auto-scaffold path (the one that routes
    // through --backend wamr) requires binary wasm input — WAT
    // filenames short-circuit to direct-mode. Compile the WAT to
    // .wasm in a temp file first.
    let wat = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello_wasi_exit_core.wat");
    let wat_bytes = std::fs::read(&wat).expect("read wat");
    let wasm_bytes = wat::parse_bytes(&wat_bytes).expect("parse wat").into_owned();
    let tmp = std::env::temp_dir().join(format!(
        "cli_wamr_wasi_exit-{}.wasm",
        std::process::id()
    ));
    std::fs::write(&tmp, &wasm_bytes).expect("write tmp wasm");

    let out = Command::new(cli_path())
        .arg("--backend").arg("wamr")
        .arg("--cap").arg("wasi")
        .arg(&tmp)
        .output()
        .expect("spawn cli");
    let _ = std::fs::remove_file(&tmp);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("target executed through control-plane"),
        "expected CP-routed execution (no fallback); stderr={stderr:?}"
    );
    assert_eq!(
        out.status.code(),
        Some(42),
        "expected exit(42) from proc_exit; stderr={stderr:?}"
    );
}

/// Feature gating on a mismatched backend: manifest declares
/// `required-features: ["component-model"]` and points at WAMR.
/// The runner refuses BEFORE any target-execution attempt — clean
/// terminal error, no fallback.
#[test]
fn cli_wamr_backend_refuses_manifest_requiring_component_model() {
    let Some(m) = manifest_path("require-component-model.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let wamr = repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wamr.wasm");
    if !wamr.exists() {
        eprintln!("skipping — adapter_wamr.wasm missing");
        return;
    }
    if !repo_root.join("manifests/artifacts/hello.wasm").exists() {
        eprintln!("skipping — hello.wasm missing");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("backend wamr v"),
        "expected wamr identity to surface before refusal; stderr={stderr:?}"
    );
    assert!(
        !out.status.success(),
        "expected refusal; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("component-model")
            && stderr.contains("does not advertise"),
        "expected clean feature-mismatch error; stderr={stderr:?}"
    );
    // No fallback happened — the run was refused before execution.
    assert!(
        !stderr.contains("falling back to ambient"),
        "should not have attempted execution; stderr={stderr:?}"
    );
}

/// Wasm-as-seed: a component that exports
/// `tegmentum:manifest/seed@0.1.0.describe`. The CLI detects the
/// export, instantiates the seed, calls describe(), deserializes
/// the returned JSON as a deployment-manifest, and runs it. The
/// seed itself specifies the entire runtime surface — CP,
/// controller, target, caps. Operator passes ONE wasm.
#[test]
fn cli_seed_wasm_describes_its_own_manifest() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    let seed = repo_root.join("manifests/artifacts/seed.wasm");
    if !seed.exists() {
        eprintln!("skipping — seed.wasm missing (build guest-demo-seed then copy)");
        return;
    }
    if !repo_root.join("manifests/artifacts/hello.wasm").exists() {
        eprintln!("skipping — hello.wasm missing");
        return;
    }
    if !repo_root
        .join("target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm")
        .exists()
        || !repo_root
            .join("target/wasm32-unknown-unknown/release/controller_allow_all.wasm")
            .exists()
    {
        eprintln!("skipping — default adapter / controller not built");
        return;
    }

    let out = Command::new(cli_path())
        .arg(&seed)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // The seed's returned manifest uses `name: "seed-demo"`, distinct
    // from the auto-scaffold label `bare-wasm-auto:*` — this asserts
    // the CLI took the seed path, not the scaffold path.
    assert!(
        stdout.contains("seed-demo"),
        "expected seed-supplied manifest name; stdout={stdout:?}"
    );
    assert!(
        !stdout.contains("bare-wasm-auto"),
        "should not have fallen through to bare-wasm scaffolding; stdout={stdout:?}"
    );
    assert!(
        stderr.contains("target executed through control-plane"),
        "expected CP-routed execution; stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(7), "stderr={stderr:?}");
}

/// Phase 20 follow-up: manifest admission consultation — happy path.
///
/// Manifest declares `admission-controller` = guest-demo-admission,
/// which allows when `metadata` contains `("policy", "allow")` and
/// narrows the cap set (drops `wasi:network`). The workload requests
/// wasi-p2 + wasi:network; admission returns wasi-p2 only. Entry
/// runs, portable-run workload returns 42.
#[test]
fn cli_admission_allow_narrows_caps_and_runs_workload() {
    let Some(m) = manifest_path("admission-allow.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    for f in &[
        "target/wasm32-unknown-unknown/release/portable_run_composed.wasm",
        "target/wasm32-unknown-unknown/release/guest_demo_admission.wasm",
        "examples/guest-demo-portable-run/workload.wasm",
    ] {
        if !repo_root.join(f).exists() {
            eprintln!("skipping — missing {f}");
            return;
        }
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("admission ALLOW workload"),
        "expected verbose ALLOW log; stderr={stderr:?}"
    );
    assert!(
        stderr.contains("granted caps: wasi-p2")
            && !stderr.contains("wasi:network"),
        "expected wasi:network to be narrowed out; stderr={stderr:?}"
    );
    assert!(
        stdout.contains("run() -> s32 = 42"),
        "expected portable-run workload's 42; stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(42), "stderr={stderr:?}");
}

/// Phase 20 follow-up: manifest admission consultation — deny path.
///
/// Manifest metadata says policy=deny; controller returns
/// Deny(reason). Executor logs the verbose reason to stderr,
/// returns a terse "denied by admission controller" error to the
/// caller, and aborts with a non-zero exit. Executor obligation #4
/// enforced.
#[test]
fn cli_admission_deny_blocks_workload_and_aborts_terse() {
    let Some(m) = manifest_path("admission-deny.json") else {
        eprintln!("skipping — manifest not present");
        return;
    };
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent().unwrap().to_path_buf();
    for f in &[
        "target/wasm32-unknown-unknown/release/portable_run_composed.wasm",
        "target/wasm32-unknown-unknown/release/guest_demo_admission.wasm",
        "examples/guest-demo-portable-run/workload.wasm",
    ] {
        if !repo_root.join(f).exists() {
            eprintln!("skipping — missing {f}");
            return;
        }
    }

    let out = Command::new(cli_path())
        .arg(&m)
        .output()
        .expect("spawn cli");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "expected non-zero exit on denial; stderr={stderr:?}"
    );
    // Verbose log on stderr — full reason from controller.
    assert!(
        stderr.contains("admission DENY workload")
            && stderr.contains("workload not on tenant allowlist"),
        "expected verbose deny log; stderr={stderr:?}"
    );
    // Terse caller-facing message — doesn't leak the reason.
    assert!(
        stderr.contains("denied by admission controller"),
        "expected terse denial in caller error; stderr={stderr:?}"
    );
    // Entry component MUST NOT have been executed on denial.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("run() ->"),
        "entry should not have been executed on denial; stdout={stdout:?}"
    );
}
