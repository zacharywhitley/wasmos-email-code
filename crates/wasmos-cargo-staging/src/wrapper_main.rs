//! `wasmos-cargo-wrapper` — the fixed command wrapper described in
//! design brief §8.5. Supplied from a host-controlled read-only mount
//! inside the sandbox; its only input is the `BuildRequest` JSON file
//! the host wrote under `<metadata>/build-request.json`.
//!
//! Usage inside the sandbox (always invoked with these two argv
//! elements, no shell interpolation):
//!
//! ```text
//! wasmos-cargo-wrapper <request-path> <workspace-cwd>
//! ```
//!
//! The wrapper never reads argv past position 2, never calls the
//! shell, and never trusts the environment for cargo flags. All
//! build options come from the JSON file.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use wasmos_cargo_staging::request::BuildRequest;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("wasmos-cargo-wrapper: expected 2 arguments, got {}", args.len() - 1);
        eprintln!("usage: wasmos-cargo-wrapper <request-json-path> <workspace-cwd>");
        return ExitCode::from(2);
    }
    let request_path = PathBuf::from(&args[1]);
    let cwd = PathBuf::from(&args[2]);

    let mut buf = String::new();
    match std::fs::File::open(&request_path).and_then(|mut f| f.read_to_string(&mut buf)) {
        Ok(_) => {}
        Err(e) => {
            eprintln!("wasmos-cargo-wrapper: read {request_path:?}: {e}");
            return ExitCode::from(2);
        }
    }
    let req: BuildRequest = match serde_json::from_str(&buf) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("wasmos-cargo-wrapper: parse build-request: {e}");
            return ExitCode::from(2);
        }
    };
    // Track C — pre-exec cgroup join. If WASMOS_JOB_CGROUP is set,
    // write our own pid into that cgroup's cgroup.procs BEFORE
    // exec'ing cargo. Descendants that cargo + build.rs fork then
    // inherit cgroup membership, closing the race the MxcProvider's
    // post-spawn attach would otherwise leave open.
    if let Some(cgroup_path) = std::env::var_os("WASMOS_JOB_CGROUP") {
        let path = std::path::PathBuf::from(cgroup_path).join("cgroup.procs");
        let my_pid = std::process::id();
        if let Err(e) = std::fs::write(&path, my_pid.to_string()) {
            eprintln!(
                "wasmos-cargo-wrapper: pre-exec cgroup join {path:?} failed: {e}",
            );
            return ExitCode::from(2);
        }
    }

    let argv = req.argv();
    // argv[0] is "cargo" — use the host-provided cargo on PATH.
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&cwd);
    // Explicit env — never inherit host RUSTFLAGS, proxy vars,
    // credentials, etc. Per design brief §7 cargo-specific hazards.
    cmd.env_clear();
    cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin");
    cmd.env("HOME", "/home/build");
    cmd.env("CARGO_HOME", "/cargo");
    cmd.env("CARGO_TARGET_DIR", "/build/target");
    cmd.env("TMPDIR", "/tmp/build");
    cmd.env("CARGO_NET_OFFLINE", "true");

    match cmd.status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("wasmos-cargo-wrapper: spawn cargo: {e}");
            ExitCode::from(2)
        }
    }
}
