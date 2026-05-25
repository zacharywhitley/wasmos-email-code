//! `wasmmachine run <app> [-- args]` — launch an installed package as an app.
//!
//! Resolves the package's entrypoint component, wires its declared capabilities,
//! and runs it under wasmtime — directly, as a wasip2 component (no x86 VM; the
//! v86 emulator is only a console). Wiring:
//!   - filesystem grants  → `wasmtime --dir host::guest::mode` mounts
//!   - command grants      → an in-process command service (the same
//!     `request.json`/`response.json` protocol as `ipc-executor.sh`) over the
//!     mounted `/run/wasm/ipc`, with each granted command projected onto PATH;
//!     `python` runs the installed `python` package under wasmtime
//!   - network grants      → `-S http -S inherit-network -S allow-ip-name-lookup`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wasmmachine_types::package::{BundleComponent, BundleManifest};

use crate::cache::DaemonCache;
use crate::packages::PackageStore;

fn wasmtime() -> String {
    std::env::var("WASMTIME_PATH").unwrap_or_else(|_| "wasmtime".into())
}

/// The runnable component: the entrypoint's component, else the sole component.
fn entrypoint_component(m: &BundleManifest) -> Option<&BundleComponent> {
    if let Some(ep) = m.entrypoints.first() {
        if let Some(c) = m.components.iter().find(|c| c.name == ep.component) {
            return Some(c);
        }
    }
    m.components.first()
}

/// Normalize a capability path/glob ("/workspace/**") to a mount directory.
fn mount_dir(grant_path: &str) -> &str {
    grant_path.trim_end_matches("/**").trim_end_matches("/*").trim_end_matches('/')
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

/// Launch installed package `name`, forwarding `args`. Returns its exit code.
pub fn run_app(data_dir: &str, name: &str, args: &[String]) -> Result<i32, String> {
    let data = Path::new(data_dir);
    let cache = DaemonCache::new(data.join("cache"));
    let store = PackageStore::new(data.join("packages"));

    let manifest = store
        .get_latest(name)
        .ok_or_else(|| format!("package '{name}' is not installed (run `wasmmachine package install`)"))?
        .clone();
    let comp = entrypoint_component(&manifest)
        .ok_or_else(|| format!("package '{name}' has no runnable component"))?;
    let wasm = cache
        .get(&comp.artifact.digest)
        .ok_or_else(|| format!("component artifact not cached: {}", comp.artifact.digest))?;

    let runtime = data.join("run").join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&runtime);
    std::fs::create_dir_all(&runtime).map_err(|e| format!("create runtime dir: {e}"))?;

    let caps = manifest.default_capabilities.clone().unwrap_or_default();

    // Filesystem grants → --dir mounts (a host dir mirrors each guest path).
    let mut dirs: Vec<String> = Vec::new();
    let mut ipc_host: Option<PathBuf> = None;
    let mut workspace_host: Option<PathBuf> = None;
    for g in &caps.filesystem {
        let guest = mount_dir(&g.path);
        if guest.is_empty() {
            continue;
        }
        let host = runtime.join(guest.trim_start_matches('/'));
        std::fs::create_dir_all(&host).map_err(|e| format!("create {}: {e}", host.display()))?;
        let mode = if g.mode == "read" { "readonly" } else { "readwrite" };
        dirs.push(format!("{}::{}::{}", host.display(), guest, mode));
        if guest == "/run/wasm/ipc" {
            ipc_host = Some(host.clone());
        }
        if guest == "/workspace" {
            workspace_host = Some(host.clone());
        }
    }
    let workspace = workspace_host.unwrap_or_else(|| runtime.join("workspace"));
    let _ = std::fs::create_dir_all(&workspace);

    // Command service: project granted commands onto PATH, serve the mailbox.
    let mut service: Option<CommandService> = None;
    if !caps.commands.is_empty() {
        let ipc = ipc_host.clone().ok_or(
            "package grants `commands` but no /run/wasm/ipc filesystem grant for the mailbox",
        )?;
        let bindir = runtime.join("bin");
        std::fs::create_dir_all(&bindir).map_err(|e| e.to_string())?;
        for c in &caps.commands {
            write_command_wrapper(&bindir, &runtime, &c.command, &store, &cache, &workspace)?;
        }
        service = Some(CommandService::start(ipc, workspace.clone(), bindir));
    }

    // Spawn the app component under wasmtime.
    let mut cmd = Command::new(wasmtime());
    cmd.arg("run");
    if !caps.network.is_empty() {
        cmd.args(["-S", "http", "-S", "inherit-network", "-S", "allow-ip-name-lookup"]);
    }
    for d in &dirs {
        cmd.arg("--dir").arg(d);
    }
    cmd.arg(&wasm);
    if let Some(ep) = manifest.entrypoints.first() {
        for a in &ep.args {
            cmd.arg(a);
        }
    }
    for a in args {
        cmd.arg(a);
    }
    let status = cmd.status().map_err(|e| format!("spawn wasmtime: {e}"));

    if let Some(svc) = service.take() {
        svc.stop();
    }
    let _ = std::fs::remove_dir_all(&runtime);
    Ok(status?.code().unwrap_or(-1))
}

/// Write a PATH wrapper for a granted command. `python` runs the installed
/// `python` package under wasmtime; anything else delegates to the host binary.
fn write_command_wrapper(
    bindir: &Path,
    runtime: &Path,
    command: &str,
    store: &PackageStore,
    cache: &DaemonCache,
    workspace: &Path,
) -> Result<(), String> {
    let path = bindir.join(command);
    let script = match command {
        "python" | "python3" => python_wrapper(runtime, store, cache, workspace)?,
        other => format!("#!/bin/sh\nexec {other} \"$@\"\n"),
    };
    std::fs::write(&path, script).map_err(|e| format!("write wrapper {command}: {e}"))?;
    make_executable(&path)?;
    Ok(())
}

/// Build a `python` launcher that runs the installed wasip2 `python.wasm` under
/// wasmtime with its bundled stdlib mounted (mirrors `python-executor.sh`).
fn python_wrapper(
    runtime: &Path,
    store: &PackageStore,
    cache: &DaemonCache,
    workspace: &Path,
) -> Result<String, String> {
    let pkg = store
        .get_latest("python")
        .ok_or("command `python` granted but the `python` package is not installed")?;
    let comp = entrypoint_component(pkg).ok_or("python package has no component")?;
    let pywasm = cache
        .get(&comp.artifact.digest)
        .ok_or("python component artifact not cached")?;
    let stdlib_entry = pkg
        .filesystem
        .iter()
        .find(|f| f.path.ends_with(".tar.gz"))
        .ok_or("python package has no stdlib tarball")?;
    let stdlib_tgz = cache
        .get(&stdlib_entry.artifact.digest)
        .ok_or("python stdlib artifact not cached")?;

    // Extract the stdlib once; mount it at /pylib and point PYTHONPATH at it.
    let pylib = runtime.join("pylib");
    std::fs::create_dir_all(&pylib).map_err(|e| e.to_string())?;
    let ok = Command::new("tar")
        .arg("xzf")
        .arg(&stdlib_tgz)
        .arg("-C")
        .arg(&pylib)
        .status()
        .map_err(|e| format!("extract stdlib: {e}"))?
        .success();
    if !ok {
        return Err("failed to extract python stdlib".into());
    }
    let pythonpath = python_pythonpath(&pylib);

    Ok(format!(
        "#!/bin/sh\nexec {wt} run -S inherit-network -S allow-ip-name-lookup \
         --dir {pylib}::/pylib --dir {ws}::/workspace::readwrite \
         --env PYTHONPATH={pp} {py} \"$@\"\n",
        wt = wasmtime(),
        pylib = pylib.display(),
        ws = workspace.display(),
        pp = pythonpath,
        py = pywasm.display(),
    ))
}

/// Derive the guest PYTHONPATH from the extracted stdlib: `/pylib/Lib` plus the
/// `cross-build/<triple>/build/lib.wasi-wasm32-X.Y` sysconfig dir, if present.
fn python_pythonpath(pylib: &Path) -> String {
    let mut parts = vec!["/pylib/Lib".to_string()];
    let cross = pylib.join("cross-build");
    if let Ok(triples) = std::fs::read_dir(&cross) {
        'outer: for triple in triples.flatten() {
            let build = triple.path().join("build");
            if let Ok(libs) = std::fs::read_dir(&build) {
                for e in libs.flatten() {
                    let n = e.file_name();
                    let n = n.to_string_lossy();
                    if n.starts_with("lib.wasi-wasm32-") {
                        parts.push(format!(
                            "/pylib/cross-build/{}/build/{}",
                            triple.file_name().to_string_lossy(),
                            n
                        ));
                        break 'outer;
                    }
                }
            }
        }
    }
    parts.join(":")
}

/// In-process command service: serves the `request.json`/`response.json` mailbox
/// (same protocol as `ipc-executor.sh`) on a background thread.
struct CommandService {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CommandService {
    fn start(ipc: PathBuf, workspace: PathBuf, bindir: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let ready = ipc.join("ready");
            let request = ipc.join("request.json");
            let path_env = format!(
                "{}:{}",
                bindir.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            while !flag.load(Ordering::Relaxed) {
                if ready.exists() && request.exists() {
                    let resp = serve_request(&request, &workspace, &path_env);
                    let _ = std::fs::write(ipc.join("response.json"), resp);
                    let _ = std::fs::write(ipc.join("done"), b"1");
                    let _ = std::fs::remove_file(&ready);
                    let _ = std::fs::remove_file(&request);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        CommandService { stop, handle: Some(handle) }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Run one command request and return the response JSON.
fn serve_request(request: &Path, workspace: &Path, path_env: &str) -> String {
    let err = |msg: String| {
        serde_json::json!({"stdout": "", "stderr": msg, "exit_code": 1, "timed_out": false})
            .to_string()
    };
    let body = match std::fs::read_to_string(request) {
        Ok(b) => b,
        Err(e) => return err(format!("read request: {e}")),
    };
    let v: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => return err(format!("bad request json: {e}")),
    };
    let argv: Vec<String> = v
        .get("argv")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if argv.is_empty() {
        return err("empty argv".into());
    }
    // Map the logical /workspace to the real workspace dir.
    let cwd_req = v.get("cwd").and_then(|c| c.as_str()).unwrap_or("/workspace");
    let cwd = if cwd_req == "/workspace" || cwd_req.starts_with("/workspace/") {
        workspace.join(cwd_req.trim_start_matches("/workspace").trim_start_matches('/'))
    } else {
        PathBuf::from(cwd_req)
    };

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.env("PATH", path_env);
    if let Some(env) = v.get("env").and_then(|e| e.as_object()) {
        for (k, val) in env {
            if let Some(s) = val.as_str() {
                cmd.env(k, s);
            }
        }
    }
    if cwd.is_dir() {
        cmd.current_dir(&cwd);
    }
    match cmd.output() {
        Ok(out) => serde_json::json!({
            "stdout": String::from_utf8_lossy(&out.stdout),
            "stderr": String::from_utf8_lossy(&out.stderr),
            "exit_code": out.status.code().unwrap_or(-1),
            "timed_out": false,
        })
        .to_string(),
        Err(e) => err(format!("spawn `{}`: {e}", argv[0])),
    }
}
