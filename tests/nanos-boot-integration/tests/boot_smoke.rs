//! Nanos boot integration test — real-QEMU, real-swtpm, real-kernel.
//!
//! This suite closes the "we tracked down a lot of bugs but the tests
//! didn't catch them" gap. Every bug the current session dug out lived
//! at the wasmos-Rust ↔ Nanos-kernel ↔ swtpm boundary — a boundary no
//! unit test can reach. See `README.md` for the SHA-by-SHA map.
//!
//! Both `#[test]` fns are `#[ignore]`d by default so `cargo test
//! --workspace` stays fast; `just test-nanos-boot` opts in explicitly
//! via `-- --ignored`.
//!
//! Skip logic (see `probe_prereqs`): every prereq is checked at the
//! top; a missing prereq prints a clear `SKIP: <reason>` and returns
//! Ok — the test does not panic. That way a CI environment without
//! (say) swtpm still sees a green run, and a developer running
//! `just test-nanos-boot` on a laptop without one of the tools sees
//! exactly what's missing rather than a mysterious failure.

use std::{
    fs,
    io::Read,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use wait_timeout::ChildExt;

// ---------------------------------------------------------------------
// Config knobs — all overridable via env vars so CI can point them at
// alternate paths without patching source.
// ---------------------------------------------------------------------

/// Fallback path to the built Nanos kernel image. Overridable via
/// `WASMOS_NANOS_KERNEL`. This is the artefact produced by the
/// tegmentum/nanos fork under `deploy/nanos/patches/`; see
/// `deploy/nanos/patches/README.md`.
const DEFAULT_NANOS_KERNEL: &str =
    "/Users/zacharywhitley/git/nanos/output/platform/pc/bin/kernel.img";

/// Serial-console port for the host-side HTTP fixture server the
/// guest fetches its manifest + blake3 blobs from (via 10.0.2.2:8000
/// under QEMU user-mode networking). Port collision → skip.
const FIXTURE_HTTP_PORT: u16 = 8000;

/// QEMU boot hard cap. Prior boots complete the JSON summary within
/// ~10s on macOS/HVF and ~20s on macOS/TCG; 60s leaves plenty of
/// slack for a cold CI runner.
const QEMU_TIMEOUT: Duration = Duration::from_secs(60);

/// Poll interval + budget for "swtpm socket appeared".
const SWTPM_SOCK_WAIT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------

/// Golden path: TPM attached → JSON reports every field populated.
///
/// This is the test that would have caught the seven boundary bugs
/// enumerated in `README.md`. If it greens, all seven fixes are still
/// intact end-to-end.
#[test]
#[ignore = "boots QEMU + swtpm; opt in via `just test-nanos-boot` or `cargo test -- --ignored`"]
fn boot_smoke_reports_tpm_present() -> Result<()> {
    let Some(env) = prepare_env()? else {
        return Ok(());
    };
    let mut ctx = BootContext::launch(&env, /*with_tpm=*/ true)?;
    ctx.wait_for_summary()?;

    let summary = ctx.parse_boot_summary()?;
    assert_boot_summary_tpm_present(&summary)?;

    let serial = ctx.serial_log_text();
    assert!(
        serial.contains("tpm: discovery ok"),
        "expected `tpm: discovery ok` on serial (kernel ACPI TPM2 discovery); \
         tail of serial log:\n{}",
        tail(&serial, 60)
    );
    assert!(
        serial.contains("tpm: startup ok"),
        "expected `tpm: startup ok` on serial (kernel TPM2_Startup — commit 87c390cc); \
         tail of serial log:\n{}",
        tail(&serial, 60)
    );
    Ok(())
}

/// No-TPM path — QEMU launched without the -chardev/-tpmdev/-device
/// triplet. Boot still completes; JSON reports `present:false`.
#[test]
#[ignore = "boots QEMU without TPM; opt in via `just test-nanos-boot` or `cargo test -- --ignored`"]
fn boot_smoke_survives_missing_tpm() -> Result<()> {
    let Some(env) = prepare_env()? else {
        return Ok(());
    };
    let mut ctx = BootContext::launch(&env, /*with_tpm=*/ false)?;
    ctx.wait_for_summary()?;

    let summary = ctx.parse_boot_summary()?;
    let tpm = summary
        .get("tpm")
        .ok_or_else(|| anyhow!("boot summary missing `tpm` field: {summary}"))?;
    assert_eq!(
        tpm.get("present"),
        Some(&serde_json::Value::Bool(false)),
        "expected tpm.present == false when no CRB device attached; summary was {summary}"
    );
    assert_eq!(
        tpm.get("health").and_then(|v| v.as_str()),
        Some("absent"),
        "expected tpm.health == \"absent\" when no CRB device attached; summary was {summary}"
    );
    // Slice-5 fix (`b8063ece9`) — when `select_backend()` finds no
    // available backend, the fallback returns `TpmSummary::absent()`
    // whose `engine: None` serialises as JSON `null`. The pre-Slice-5
    // shape lied by stamping `engine = "nanos-crb"` regardless of
    // which backends were compiled in. Test both assertions:
    //   1. engine field IS present (not missing keys)
    //   2. engine field IS null (not a fabricated backend name)
    let engine = tpm
        .get("engine")
        .ok_or_else(|| anyhow!("tpm.engine field missing; summary was {summary}"))?;
    assert!(
        engine.is_null(),
        "expected tpm.engine == null when no CRB device attached (Slice-5 \
         fallback contract); got {engine:?}; summary was {summary}"
    );
    // Task-#21 sibling closure — the `providers` field is gated on
    // `tpm.present == true`. With no CRB device the probe emits zero
    // rows, so wasmos-node's `render_json` omits the field entirely
    // rather than emitting an empty `{registered_count:0, rows:[]}`
    // block (would be operator noise). The `wasmos-node`
    // `render_json_omits_providers_field_when_probe_finds_no_rows`
    // unit test pins the same shape at the render layer; this is the
    // end-to-end mirror.
    assert!(
        summary.get("providers").is_none(),
        "expected `providers` field to be absent when no CRB device attached \
         (mirrors tpm.present=false gating); summary was {summary}"
    );

    let serial = ctx.serial_log_text();
    // With no CRB device the kernel's rprintf lines must NOT fire —
    // if they do, ACPI/CRB discovery is finding phantom hardware.
    assert!(
        !serial.contains("tpm: startup ok"),
        "unexpected `tpm: startup ok` on serial with no TPM attached; \
         tail of serial log:\n{}",
        tail(&serial, 60)
    );
    Ok(())
}

// ---------------------------------------------------------------------
// Prereq probing + workspace-root resolution
// ---------------------------------------------------------------------

/// The resolved environment a `#[test]` fn needs: paths + verified
/// prereqs. `None` means "skipped — reason already logged to stderr."
fn prepare_env() -> Result<Option<TestEnv>> {
    // Host-platform gate: we've only validated x86_64-linux + macOS
    // (aarch64 or x86_64). Other hosts likely lack a working qemu path.
    if !host_supported() {
        skip(&format!(
            "unsupported host `{}-{}` — this suite validates only x86_64-linux and macOS",
            std::env::consts::ARCH,
            std::env::consts::OS
        ));
        return Ok(None);
    }
    for tool in ["qemu-system-x86_64", "swtpm", "python3", "just"] {
        if which::which(tool).is_err() {
            skip(&format!("`{tool}` not on PATH"));
            return Ok(None);
        }
    }
    // `ops` may be installed to ~/.ops/bin/ops (its installer's
    // default) OR on PATH — either satisfies the prereq. Downstream
    // we invoke `ops` bare, so we prepend ~/.ops/bin to PATH later if
    // that's where the binary lives.
    let ops_path = resolve_ops()?;

    let workspace_root = workspace_root();
    let elf_path = workspace_root
        .join("target/x86_64-unknown-linux-musl/release/wasmos-node");
    if !elf_path.exists() {
        eprintln!(
            "wasmos-node ELF missing at {}; invoking `just build-node-x86_64-linux`...",
            elf_path.display()
        );
        let status = Command::new("just")
            .arg("build-node-x86_64-linux")
            .current_dir(&workspace_root)
            .status()
            .context("failed to invoke `just build-node-x86_64-linux`")?;
        if !status.success() {
            bail!(
                "`just build-node-x86_64-linux` failed with {status}; \
                 see stderr above"
            );
        }
        if !elf_path.exists() {
            bail!(
                "`just build-node-x86_64-linux` reported success but \
                 the ELF is still not present at {}",
                elf_path.display()
            );
        }
    }

    let kernel_path = PathBuf::from(
        std::env::var("WASMOS_NANOS_KERNEL")
            .unwrap_or_else(|_| DEFAULT_NANOS_KERNEL.to_string()),
    );
    if !kernel_path.exists() {
        skip(&format!(
            "Nanos kernel image not present at {} — build it via the \
             tegmentum/nanos fork (see deploy/nanos/patches/README.md) or set \
             WASMOS_NANOS_KERNEL to an alternate location",
            kernel_path.display()
        ));
        return Ok(None);
    }

    if !port_free(FIXTURE_HTTP_PORT) {
        skip(&format!(
            "port {FIXTURE_HTTP_PORT} is already in use (fixture HTTP server \
             would collide) — free it and retry"
        ));
        return Ok(None);
    }

    Ok(Some(TestEnv {
        workspace_root,
        elf_path,
        kernel_path,
        ops_path,
        fixture_root: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
    }))
}

fn host_supported() -> bool {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => true,
        ("macos", _) => true, // aarch64 or x86_64 — both use accel=tcg for x86 guest
        _ => false,
    }
}

/// Emit a skip message that shows up in `cargo test -- --nocapture`
/// AND under the default (captured) output. Prefixed so
/// `grep '^SKIP:'` picks these out of CI logs.
fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
    println!("SKIP: {reason}");
}

/// Locate the `ops` binary. Ops's installer drops it at
/// `~/.ops/bin/ops` — that path is NOT on default PATH.
fn resolve_ops() -> Result<PathBuf> {
    if let Ok(p) = which::which("ops") {
        return Ok(p);
    }
    let home =
        std::env::var("HOME").context("$HOME unset; cannot locate ~/.ops/bin/ops")?;
    let default = PathBuf::from(home).join(".ops/bin/ops");
    if default.exists() {
        Ok(default)
    } else {
        Err(anyhow!(
            "`ops` is not on PATH and {} does not exist — install via `curl \
             https://ops.city/get.sh -sSfL | sh`",
            default.display()
        ))
    }
}

/// Return the wasmos repo root — `CARGO_MANIFEST_DIR` here is
/// `tests/nanos-boot-integration`, so three parents up is the root.
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent() // tests/
        .expect("CARGO_MANIFEST_DIR always has a parent")
        .parent() // workspace root
        .expect("tests/ always has a parent")
        .to_path_buf()
}

/// True iff we can bind INADDR_ANY on `port`. NB: binding
/// `127.0.0.1:P` on macOS succeeds even when a process is listening
/// on `[::]:P` (IPv4 and IPv6 stacks are separate), which makes an
/// IPv4-only check race-fragile. Binding `0.0.0.0` collides with
/// either family and is the right question here.
fn port_free(port: u16) -> bool {
    TcpListener::bind(("0.0.0.0", port)).is_ok()
}

struct TestEnv {
    workspace_root: PathBuf,
    elf_path: PathBuf,
    kernel_path: PathBuf,
    ops_path: PathBuf,
    fixture_root: PathBuf,
}

// ---------------------------------------------------------------------
// BootContext — orchestrates fixture staging, image build, background
// process launch, and cleanup.
// ---------------------------------------------------------------------

/// Owns every side-effect a boot needs. `Drop` reaps background
/// processes in reverse launch order (QEMU → http → swtpm) so a
/// panic mid-test never leaks a swtpm/http/qemu.
struct BootContext {
    /// Held for `Drop` cleanup — deleting the dir before the child
    /// procs exit would race their file handles, so keep the guard
    /// alive as long as the context is.
    _tmp: tempfile::TempDir,
    tmp_path: PathBuf,
    /// Absolute path to the built Nanos raw image ops produced.
    image_path: PathBuf,
    /// Path to `serial.log` — read after QEMU exits.
    serial_log_path: PathBuf,
    /// Background procs, dropped in the order below (Rust drops
    /// fields top-to-bottom in a struct, so qemu drops first).
    qemu: Option<Child>,
    http: Option<Child>,
    swtpm: Option<Child>,
}

impl BootContext {
    /// Build the image, stage fixtures, launch swtpm + http + QEMU.
    /// Returns a live `BootContext` — the caller then calls
    /// `wait_for_summary` and asserts.
    fn launch(env: &TestEnv, with_tpm: bool) -> Result<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("wasmos-nanos-boot-")
            .tempdir()
            .context("create tempdir for per-test fixture copy")?;
        let tmp_path = tmp.path().to_path_buf();

        // ---- stage fixtures under tmpdir/webroot ----------------------
        let webroot_dst = tmp_path.join("webroot");
        copy_dir_all(&env.fixture_root.join("webroot"), &webroot_dst)
            .context("copy fixture webroot into tempdir")?;

        // ---- patch the ops config with resolved absolute paths -------
        let template_src = env.fixture_root.join("nanos-node-musl.json");
        let template = fs::read_to_string(&template_src)
            .with_context(|| format!("read ops-config template {}", template_src.display()))?;
        let patched = template
            .replace("${WASMOS_NODE_ELF}", &env.elf_path.display().to_string())
            .replace("${WASMOS_NANOS_KERNEL}", &env.kernel_path.display().to_string());
        let ops_config_path = tmp_path.join("nanos-node-musl.json");
        fs::write(&ops_config_path, patched)
            .with_context(|| format!("write patched ops config to {}", ops_config_path.display()))?;

        // ---- swtpm state dir (per-tempdir; NEVER /tmp/wasmos-tpm) ----
        let swtpm_dir = tmp_path.join("swtpm");
        fs::create_dir_all(&swtpm_dir).context("create swtpm state dir")?;
        // AF_UNIX socket paths are capped at 104 bytes on macOS
        // (`sun_path[104]`). `tempfile::tempdir` under
        // `/var/folders/.../T/wasmos-nanos-boot-XXXXXX/swtpm/swtpm.sock`
        // already spends ~70 bytes on the tempdir prefix; keep the
        // socket name short so we stay comfortably under the limit.
        let swtpm_sock = swtpm_dir.join("s.sock");
        let sock_len = swtpm_sock.display().to_string().len();
        if sock_len > 100 {
            bail!(
                "swtpm socket path {} is {sock_len} bytes long — over the \
                 100-byte AF_UNIX budget shared by macOS (104) and Linux (108). \
                 $TMPDIR is unusually deep; either set TMPDIR to something \
                 shorter or run with WASMOS_TPM_ROOT=/tmp/wasmos-tpm",
                swtpm_sock.display()
            );
        }

        // ---- serial.log destination ----------------------------------
        let serial_log_path = tmp_path.join("serial.log");

        // ---- build the ops image (must happen BEFORE background procs)
        // Extend PATH with ~/.ops/bin so `ops` can invoke its own
        // sub-commands (e.g. downloading nanos releases). We also
        // pass the ops binary path explicitly so we're not sensitive
        // to the caller's PATH.
        let image_name = "wasmos-nanos-boot-smoke";
        // `ops image create` refuses to overwrite an existing image
        // with the same name; delete any leftover from a prior run.
        let _ = Command::new(&env.ops_path)
            .args(["image", "delete", image_name, "-a"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let build_out = Command::new(&env.ops_path)
            .args([
                "image",
                "create",
                "-c",
                ops_config_path.to_str().expect("ops config path is utf-8"),
                "-i",
                image_name,
                "--arch=amd64",
            ])
            .env_remove("KVM") // ops respects this; unset for reproducibility
            .current_dir(&env.workspace_root)
            .output()
            .context("invoke `ops image create`")?;
        if !build_out.status.success() {
            bail!(
                "`ops image create` failed with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                build_out.status,
                String::from_utf8_lossy(&build_out.stdout),
                String::from_utf8_lossy(&build_out.stderr)
            );
        }
        // ops writes the raw image to ~/.ops/images/<name>. Discover the
        // absolute path so QEMU doesn't need to know about ops's layout.
        let ops_images_root = env
            .ops_path
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("images"))
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let image_path = ops_images_root.join(image_name);
        if !image_path.exists() {
            bail!(
                "`ops image create` reported success but image not found at {}",
                image_path.display()
            );
        }

        // ---- background processes -----------------------------------
        // NB: `Drop` on BootContext reaps QEMU → http → swtpm in that
        // order because struct fields drop top-to-bottom in
        // declaration order. Keep that invariant if you reorder.
        let mut ctx = BootContext {
            _tmp: tmp,
            tmp_path,
            image_path,
            serial_log_path,
            qemu: None,
            http: None,
            swtpm: None,
        };

        // 1. swtpm (only when the test wants a TPM attached)
        if with_tpm {
            let mut child = Command::new("swtpm")
                .args([
                    "socket",
                    "--tpm2",
                    "--tpmstate",
                ])
                .arg(format!("dir={}", swtpm_dir.display()))
                .arg("--ctrl")
                .arg(format!("type=unixio,path={}", swtpm_sock.display()))
                .arg("--log")
                .arg("level=1") // quiet — full tracing is spammy
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("spawn swtpm")?;

            // Wait for the socket file to appear (bind() finished).
            let deadline = Instant::now() + SWTPM_SOCK_WAIT;
            while Instant::now() < deadline {
                if swtpm_sock.exists() {
                    break;
                }
                // Detect an early-exit — swtpm exits with a message like
                // "Could not find TPM 2 code" if built without tpm2.
                if let Ok(Some(status)) = child.try_wait() {
                    let mut stderr = String::new();
                    if let Some(mut s) = child.stderr.take() {
                        let _ = s.read_to_string(&mut stderr);
                    }
                    bail!("swtpm exited early with {status}\nstderr: {stderr}");
                }
                thread::sleep(Duration::from_millis(50));
            }
            if !swtpm_sock.exists() {
                let _ = child.kill();
                bail!(
                    "swtpm socket did not appear at {} within {:?}",
                    swtpm_sock.display(),
                    SWTPM_SOCK_WAIT
                );
            }
            ctx.swtpm = Some(child);
        }

        // 2. python3 -m http.server on 8000, rooted at tmpdir/webroot.
        //    `--bind 0.0.0.0` forces IPv4 — QEMU user-mode networking
        //    NATs the guest's `10.0.2.2:8000` to the host's IPv4 stack,
        //    so a python default that lands on `[::]:8000` would leave
        //    the guest unable to fetch its manifest.
        let http = Command::new("python3")
            .args([
                "-m",
                "http.server",
                &FIXTURE_HTTP_PORT.to_string(),
                "--bind",
                "0.0.0.0",
                "--directory",
            ])
            .arg(&webroot_dst)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn python3 -m http.server")?;
        ctx.http = Some(http);
        // Give http.server a moment to bind before QEMU (which fetches
        // the manifest ~immediately after boot) races it.
        let http_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < http_deadline {
            if !port_free(FIXTURE_HTTP_PORT) {
                break; // something's listening — that's our server
            }
            thread::sleep(Duration::from_millis(50));
        }
        if port_free(FIXTURE_HTTP_PORT) {
            bail!(
                "python3 -m http.server on port {FIXTURE_HTTP_PORT} did not bind \
                 within 3s — check the http child is actually python3"
            );
        }

        // 3. QEMU — assemble the arg list based on whether a TPM is
        //    attached. On macOS we use accel=tcg (HVF is fussy about
        //    q35 + tpm-crb + the Nanos boot path). On Linux we prefer
        //    KVM when /dev/kvm is writable.
        let mut qemu = Command::new("qemu-system-x86_64");
        qemu.args([
            "-machine",
            &qemu_machine_arg(),
            "-smp",
            "1",
            "-m",
            "512M",
            "-nographic",
            "-serial",
        ])
        .arg(format!("file:{}", ctx.serial_log_path.display()))
        .arg("-drive")
        .arg(format!(
            "file={},format=raw,if=virtio",
            ctx.image_path.display()
        ))
        // QEMU user-mode networking — the guest's WASMOS_MANIFEST_URL
        // points at 10.0.2.2:8000 which resolves to the host's
        // 127.0.0.1 under this stack.
        .arg("-netdev")
        .arg("user,id=net0")
        .arg("-device")
        .arg("virtio-net-pci,netdev=net0");

        if with_tpm {
            qemu.args([
                "-chardev",
            ])
            .arg(format!("socket,id=chrtpm,path={}", swtpm_sock.display()))
            .args([
                "-tpmdev",
                "emulator,id=tpm0,chardev=chrtpm",
                "-device",
                "tpm-crb,tpmdev=tpm0",
            ]);
        }

        let child = qemu
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("spawn qemu-system-x86_64")?;
        ctx.qemu = Some(child);

        Ok(ctx)
    }

    /// Wait up to `QEMU_TIMEOUT` for the JSON boot summary line to
    /// appear on the serial log. Returns as soon as the line is
    /// present so slow-TCG guests don't burn the full timeout.
    fn wait_for_summary(&mut self) -> Result<()> {
        let deadline = Instant::now() + QEMU_TIMEOUT;
        loop {
            if let Some(text) = self.serial_log_text_if_present() {
                if find_summary_line(&text).is_some() {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                let tail_text = self.serial_log_text();
                bail!(
                    "boot summary line (`{{\"adr\":\"0019\"...`) did not appear on \
                     serial within {:?}\n--- serial tail ---\n{}",
                    QEMU_TIMEOUT,
                    tail(&tail_text, 60)
                );
            }
            // Detect QEMU crashing so we don't wait the full 60s.
            if let Some(qemu) = self.qemu.as_mut() {
                if let Ok(Some(status)) = qemu.try_wait() {
                    let tail_text = self.serial_log_text();
                    bail!(
                        "qemu exited with {status} before boot summary appeared\n\
                         --- serial tail ---\n{}",
                        tail(&tail_text, 60)
                    );
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn serial_log_text(&self) -> String {
        fs::read_to_string(&self.serial_log_path).unwrap_or_default()
    }

    fn serial_log_text_if_present(&self) -> Option<String> {
        fs::read_to_string(&self.serial_log_path).ok()
    }

    fn parse_boot_summary(&self) -> Result<serde_json::Value> {
        let text = self.serial_log_text();
        let line = find_summary_line(&text).ok_or_else(|| {
            anyhow!(
                "no `{{\"adr\":\"0019\"...` boot summary line on serial log\n\
                 --- serial tail ---\n{}",
                tail(&text, 60)
            )
        })?;
        serde_json::from_str::<serde_json::Value>(line).with_context(|| {
            format!("parse boot summary line as JSON:\n{line}")
        })
    }
}

impl Drop for BootContext {
    fn drop(&mut self) {
        // Order matters: QEMU first (frees the tap device / TPM
        // socket), then http.server (frees the port), then swtpm
        // (removes its own socket file on clean exit). Every step
        // uses SIGKILL — QEMU's -nographic doesn't have a clean
        // shutdown path from the outside, and the tmpdir vanishes on
        // guard drop right after anyway.
        //
        // `let _ = ...` deliberately swallows the results — if a
        // process already exited, `kill` errors with ESRCH; we don't
        // care.
        for child in [self.qemu.as_mut(), self.http.as_mut(), self.swtpm.as_mut()]
            .into_iter()
            .flatten()
        {
            let _ = child.kill();
            // wait_timeout: reap the zombie without hanging forever
            // if the OS is slow to deliver SIGKILL. 2s is far more
            // than any of the three needs to die.
            let _ = child.wait_timeout(Duration::from_secs(2));
        }
        let _ = &self.tmp_path; // suppress dead-field warning
    }
}

// ---------------------------------------------------------------------
// Boot summary field assertions
// ---------------------------------------------------------------------

/// Assert every field of the JSON boot summary carries the value that
/// proves the seven boundary bugs (see README) are still fixed.
///
/// One combined function (rather than 8 `#[test]`s) because the
/// underlying `serial.log` is produced by one boot; splitting would
/// force the harness to boot QEMU 8 times.
fn assert_boot_summary_tpm_present(summary: &serde_json::Value) -> Result<()> {
    let expect_str = |path: &[&str], want: &str| -> Result<()> {
        let got = summary
            .pointer(&format!("/{}", path.join("/")))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow!(
                    "boot summary missing string field {:?}; summary was {summary}",
                    path
                )
            })?;
        if got != want {
            bail!(
                "boot summary field {:?} expected {want:?}, got {got:?}; \
                 summary was {summary}",
                path
            );
        }
        Ok(())
    };
    let expect_bool = |path: &[&str], want: bool| -> Result<()> {
        let got = summary
            .pointer(&format!("/{}", path.join("/")))
            .and_then(|v| v.as_bool())
            .ok_or_else(|| {
                anyhow!(
                    "boot summary missing bool field {:?}; summary was {summary}",
                    path
                )
            })?;
        if got != want {
            bail!(
                "boot summary field {:?} expected {want}, got {got}; \
                 summary was {summary}",
                path
            );
        }
        Ok(())
    };
    let expect_num = |path: &[&str], want: u64| -> Result<()> {
        let got = summary
            .pointer(&format!("/{}", path.join("/")))
            .and_then(|v| v.as_u64())
            .ok_or_else(|| {
                anyhow!(
                    "boot summary missing numeric field {:?}; summary was {summary}",
                    path
                )
            })?;
        if got != want {
            bail!(
                "boot summary field {:?} expected {want}, got {got}; \
                 summary was {summary}",
                path
            );
        }
        Ok(())
    };

    expect_str(&["phase"], "N1")?;
    expect_str(&["adr"], "0019")?;
    expect_str(&["manifest_name"], "nanos-boot-smoke")?;

    // TPM subtree — every field lands here after the seven fixes.
    expect_bool(&["tpm", "present"], true)?;
    expect_str(&["tpm", "health"], "ready")?;
    expect_str(&["tpm", "interface"], "crb")?;
    expect_num(&["tpm", "provider_count"], 5)?;
    expect_str(&["tpm", "provider_id"], "citadel-tpm2-nanos-crb")?;
    // Slice-1 field added to TpmSummary — pins that the boot-time
    // backend selector (`crate::tpm_backend::select_backend`) picked
    // the Nanos syscall backend, not the vtpm-software or
    // hwtpm-userspace fallbacks. A drift here would silently mean a
    // real Nanos host boot picked the wrong backend at runtime.
    expect_str(&["tpm", "engine"], "nanos-crb")?;

    // manufacturer is vendor-tag-dependent — swtpm's default is "IBM"
    // today, but the assertion is only that discovery succeeded (i.e.
    // not "unknown", which was the pre-`62d9721` observed value).
    let manuf = summary
        .pointer("/tpm/manufacturer")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            anyhow!(
                "boot summary missing tpm.manufacturer field; summary was {summary}"
            )
        })?;
    if manuf == "unknown" || manuf.is_empty() {
        bail!(
            "tpm.manufacturer was {manuf:?} — expected a real vendor tag \
             (regression against commit 62d9721); summary was {summary}"
        );
    }

    // Providers subtree — Task-#21 sibling closure. On the swtpm-backed
    // path the TPM probe emits 5 provider rows (attestation / sign /
    // random / seal / unseal) and wasmos-node's `providers` module
    // registers them into a local `ProviderRegistry`, then renders the
    // subtree as the console-side equivalent of the daemon's
    // `SELECT * FROM "wasmos.providers.discovered"`. Both counters
    // (`registered_count` and `rows.len()`) must equal `tpm.provider_count`
    // above — they trace back to the same probe emission.
    expect_num(&["providers", "registered_count"], 5)?;
    let rows = summary
        .pointer("/providers/rows")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            anyhow!(
                "boot summary missing providers.rows array (Task-#21 F5 parity); \
                 summary was {summary}"
            )
        })?;
    if rows.len() != 5 {
        bail!(
            "providers.rows had {} entries — expected 5 (one per TPM \
             capability); summary was {summary}",
            rows.len()
        );
    }
    for (idx, row) in rows.iter().enumerate() {
        let provider_id = row
            .pointer("/provider_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow!(
                    "providers.rows[{idx}] missing provider_id; summary was {summary}"
                )
            })?;
        if provider_id != "citadel-tpm2-nanos-crb" {
            bail!(
                "providers.rows[{idx}].provider_id was {provider_id:?} — \
                 expected \"citadel-tpm2-nanos-crb\"; summary was {summary}"
            );
        }
        let capability = row
            .pointer("/capability")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow!(
                    "providers.rows[{idx}] missing capability; summary was {summary}"
                )
            })?;
        if !capability.starts_with("crypto.") {
            bail!(
                "providers.rows[{idx}].capability was {capability:?} — expected \
                 a `crypto.*` capability id; summary was {summary}"
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// The JSON boot summary line — first line matching the fixed prefix
/// so we don't false-positive on the string appearing inside a later
/// panic printout.
fn find_summary_line(text: &str) -> Option<&str> {
    for line in text.lines() {
        // The summary line starts with `{"adr":"0019"` but SeaBIOS /
        // iPXE / the kernel occasionally prefix it with escape codes
        // or a `Booting from Hard Disk..` blurb on the same physical
        // line. Find the substring and slice from there to end-of-line.
        if let Some(start) = line.find(r#"{"adr":"0019""#) {
            let candidate = &line[start..];
            // Sanity — must parse as JSON.
            if serde_json::from_str::<serde_json::Value>(candidate).is_ok() {
                return Some(candidate);
            }
        }
    }
    None
}

fn tail(text: &str, n_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n_lines);
    lines[start..].join("\n")
}

/// Straight `fs::copy` per file, no symlink handling — the fixture
/// tree is tiny (one JSON + three blake3 files).
fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)
        .with_context(|| format!("read fixture dir {}", src.display()))?
    {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_entry = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst_entry)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &dst_entry).with_context(|| {
                format!("copy {} -> {}", entry.path().display(), dst_entry.display())
            })?;
        }
    }
    Ok(())
}

/// QEMU `-machine` value — on macOS we drop back to TCG (HVF has
/// misbehaved with the Nanos boot + tpm-crb combination); on Linux we
/// prefer KVM when writable.
fn qemu_machine_arg() -> String {
    #[cfg(target_os = "linux")]
    {
        if std::fs::metadata("/dev/kvm")
            .map(|m| !m.permissions().readonly())
            .unwrap_or(false)
        {
            return "q35,accel=kvm".to_string();
        }
    }
    // macOS + linux-without-KVM → TCG. Slower but reliable across
    // every host the suite advertises support for.
    "q35,accel=tcg".to_string()
}
