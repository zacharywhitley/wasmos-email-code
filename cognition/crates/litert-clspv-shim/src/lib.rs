//! Path D — subprocess bridge from OpenCL C to WGSL via
//! `clspv` (OpenCL C → SPIR-V) + `spirv-cross` (SPIR-V → WGSL).
//!
//! # When to use this vs [`litert-wgsl-codegen`]
//!
//! [`litert-wgsl-codegen`] is the recommended path for
//! LiteRT's DSL-preprocessed op kernels — one layer of
//! translation (DSL → WGSL).  This crate is the fallback for
//! callers who genuinely have **raw OpenCL C** sources (no
//! DSL preprocessing needed) and want an automated shader
//! translation pipeline.
//!
//! See `docs/litert-clspv-spike.md` for the full analysis of
//! why this two-layer path (CL → SPIR-V → WGSL) is inferior
//! to the direct one-layer DSL → WGSL codegen for LiteRT
//! specifically.
//!
//! # Runtime dependency
//!
//! This crate does NOT bundle clspv or spirv-cross.  It
//! probes `$PATH` for both at construction time and returns
//! [`ClspvError::ToolchainMissing`] with actionable install
//! instructions if either is absent.
//!
//! # Wiring
//!
//! ```no_run
//! use litert_clspv_shim::{ClspvBridge, ClspvError};
//!
//! let bridge = ClspvBridge::from_path()?;   // probes $PATH for clspv + spirv-cross
//! let wgsl = bridge.compile("__kernel void add(...) { ... }")?;
//! # Ok::<(), ClspvError>(())
//! ```

use std::path::PathBuf;
use std::process::Command;

use thiserror::Error;

/// Errors the bridge may raise.
#[derive(Debug, Error)]
pub enum ClspvError {
    /// One of clspv / spirv-cross is missing from `$PATH`.
    /// The `install_hint` names the missing tool + a
    /// suggested install route (build from source; brew for
    /// spirv-cross).
    #[error("clspv toolchain incomplete: {missing} not found on $PATH ({install_hint})")]
    ToolchainMissing {
        missing: &'static str,
        install_hint: &'static str,
    },
    /// A subprocess ran but exited with a non-zero status.
    /// `tool` names the failing tool; `status_code` is its
    /// exit code (None on signal-terminated); `stderr` is the
    /// captured error stream (may be lossy UTF-8).
    #[error("{tool} failed (status={status_code:?}): {stderr}")]
    SubprocessFailed {
        tool: &'static str,
        status_code: Option<i32>,
        stderr: String,
    },
    /// Local I/O failed (tempfile create / read / write).
    /// Wraps [`std::io::Error`]'s display.
    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for ClspvError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// The bridge — holds resolved paths to the two tools so
/// each compile call doesn't re-probe.
#[derive(Debug, Clone)]
pub struct ClspvBridge {
    clspv: PathBuf,
    spirv_cross: PathBuf,
}

impl ClspvBridge {
    /// Locate `clspv` + `spirv-cross` on `$PATH` and construct
    /// a bridge.  Fails fast with
    /// [`ClspvError::ToolchainMissing`] if either is absent.
    pub fn from_path() -> Result<Self, ClspvError> {
        let path_env =
            std::env::var_os("PATH").unwrap_or_else(|| std::ffi::OsString::from(""));
        Self::from_path_in(path_env)
    }

    /// Probe an explicit PATH-shaped string for the tools.  Useful
    /// for tests + callers that want deterministic search without
    /// mutating `std::env::set_var("PATH", ...)` (which is
    /// process-wide state and races with other threads).
    ///
    /// # Errors
    ///
    /// Same shape as [`from_path`](Self::from_path).
    pub fn from_path_in(
        path_env: impl AsRef<std::ffi::OsStr>,
    ) -> Result<Self, ClspvError> {
        let path_env = path_env.as_ref();
        let clspv =
            which_path_in("clspv", path_env).ok_or(ClspvError::ToolchainMissing {
                missing: "clspv",
                install_hint:
                    "build from source: git clone https://github.com/google/clspv && \
                     python3 utils/fetch_sources.py && mkdir build && cd build && cmake .. && make",
            })?;
        let spirv_cross =
            which_path_in("spirv-cross", path_env).ok_or(ClspvError::ToolchainMissing {
                missing: "spirv-cross",
                install_hint: "brew install spirv-cross (or build from KhronosGroup/SPIRV-Cross)",
            })?;
        Ok(Self { clspv, spirv_cross })
    }

    /// Explicit-path constructor for callers that install the
    /// tools somewhere non-standard.  Skips the `$PATH` probe.
    pub fn with_paths(clspv: impl Into<PathBuf>, spirv_cross: impl Into<PathBuf>) -> Self {
        Self {
            clspv: clspv.into(),
            spirv_cross: spirv_cross.into(),
        }
    }

    /// Path to `clspv` this bridge resolved.
    pub fn clspv_path(&self) -> &std::path::Path {
        &self.clspv
    }

    /// Path to `spirv-cross` this bridge resolved.
    pub fn spirv_cross_path(&self) -> &std::path::Path {
        &self.spirv_cross
    }

    /// Compile OpenCL C source to WGSL.  Two subprocess
    /// invocations: clspv → SPIR-V bytecode, then spirv-cross
    /// with `--wgsl` → WGSL text.  Uses tempfiles for the
    /// intermediate + no shell interpolation of the source.
    ///
    /// # Errors
    ///
    /// - `SubprocessFailed { tool: "clspv", ... }` for compile
    ///   errors, unsupported OpenCL features, etc.
    /// - `SubprocessFailed { tool: "spirv-cross", ... }` for
    ///   WGSL codegen gaps (subgroup ops, atomics on f16, image
    ///   sampler modes clspv emitted but spirv-cross can't
    ///   translate).
    /// - `Io(...)` on tempfile failure.
    pub fn compile(&self, opencl_source: &str) -> Result<String, ClspvError> {
        // 1. Write source to a tempfile with `.cl` extension —
        //    clspv sniffs the extension for source-language
        //    dispatch.
        let src_file = tempfile::Builder::new()
            .prefix("clspv-shim-src-")
            .suffix(".cl")
            .tempfile()?;
        std::fs::write(src_file.path(), opencl_source)?;

        // 2. Prepare a sibling output file for the SPIR-V.
        let spv_file = tempfile::Builder::new()
            .prefix("clspv-shim-out-")
            .suffix(".spv")
            .tempfile()?;

        // 3. Run clspv.
        run_capture(
            &self.clspv,
            &["-o".as_ref(), spv_file.path().as_os_str(), src_file.path().as_os_str()],
            "clspv",
        )?;

        // 4. Run spirv-cross with --wgsl on the SPIR-V.  Captures
        //    the WGSL from stdout.
        let out = run_capture_stdout(
            &self.spirv_cross,
            &["--wgsl".as_ref(), spv_file.path().as_os_str()],
            "spirv-cross",
        )?;

        Ok(out)
    }
}

/// Probe `$PATH` for a binary by name.  Returns the first
/// match — same semantics as unix `command -v`.  Skips
/// non-executable matches on Unix.
fn which_path(name: &str) -> Option<PathBuf> {
    which_path_in(name, std::env::var_os("PATH")?)
}

/// Probe `path_env` (an explicit PATH-shaped string) for a
/// binary by name.  Broken out so tests can synthesize a
/// PATH-empty scenario without mutating `std::env::set_var("PATH", "")`,
/// which is process-wide state and races with other tests
/// under `cargo test`'s default parallel scheduler.
fn which_path_in(name: &str, path_env: impl AsRef<std::ffi::OsStr>) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_env.as_ref()) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = candidate.metadata() {
                    if md.permissions().mode() & 0o111 != 0 {
                        return Some(candidate);
                    }
                }
            }
            #[cfg(not(unix))]
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// Run `tool` with `args`, mapping non-zero exits to
/// [`ClspvError::SubprocessFailed`].  Discards stdout — used
/// for tools that write to their `-o` file (clspv).
fn run_capture(
    tool: &std::path::Path,
    args: &[&std::ffi::OsStr],
    label: &'static str,
) -> Result<(), ClspvError> {
    let out = Command::new(tool).args(args).output()?;
    if !out.status.success() {
        return Err(ClspvError::SubprocessFailed {
            tool: label,
            status_code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Run `tool` with `args`, returning captured stdout on
/// success (or [`ClspvError::SubprocessFailed`] on non-zero
/// exit).  Used for tools that emit result on stdout
/// (spirv-cross).
fn run_capture_stdout(
    tool: &std::path::Path,
    args: &[&std::ffi::OsStr],
    label: &'static str,
) -> Result<String, ClspvError> {
    let out = Command::new(tool).args(args).output()?;
    if !out.status.success() {
        return Err(ClspvError::SubprocessFailed {
            tool: label,
            status_code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_path_errors_when_clspv_missing() {
        // Uses the from_path_in(path) explicit-PATH constructor
        // rather than mutating std::env::set_var("PATH", ""),
        // which is process-wide state and races with other tests
        // under cargo test's default parallel scheduler.  Empty
        // PATH ⇒ no probe candidates ⇒ ToolchainMissing.
        let r = ClspvBridge::from_path_in("");
        match r {
            Ok(_) => panic!("expected ToolchainMissing on empty PATH"),
            Err(ClspvError::ToolchainMissing { missing, install_hint }) => {
                assert_eq!(missing, "clspv");
                assert!(install_hint.contains("git clone"), "actionable hint");
            }
            Err(other) => panic!("expected ToolchainMissing, got {other:?}"),
        }
    }

    #[test]
    fn with_paths_bypasses_probe() {
        // Explicit paths — no filesystem check, no PATH probe.
        let b = ClspvBridge::with_paths("/opt/clspv/bin/clspv", "/opt/spirv/bin/spirv-cross");
        assert_eq!(b.clspv_path(), std::path::Path::new("/opt/clspv/bin/clspv"));
        assert_eq!(
            b.spirv_cross_path(),
            std::path::Path::new("/opt/spirv/bin/spirv-cross")
        );
    }

    #[test]
    fn compile_reports_subprocess_failure_when_tool_absent() {
        // Point at a non-existent tool.  The `run_capture`
        // path returns Io on the ENOENT before we even touch
        // spirv-cross.
        let b = ClspvBridge::with_paths("/nonexistent/clspv-xyz", "/nonexistent/spirv-cross-xyz");
        let err = b.compile("__kernel void k() {}").unwrap_err();
        match err {
            ClspvError::Io(msg) => {
                assert!(
                    msg.to_lowercase().contains("no such file")
                        || msg.to_lowercase().contains("not found")
                        || msg.to_lowercase().contains("cannot find"),
                    "expected ENOENT-shaped message: {msg}"
                );
            }
            other => panic!("expected Io, got {other:?}"),
        }
    }

    #[test]
    fn error_display_includes_context() {
        let e = ClspvError::ToolchainMissing {
            missing: "clspv",
            install_hint: "install X",
        };
        let s = e.to_string();
        assert!(s.contains("clspv"));
        assert!(s.contains("install X"));

        let e = ClspvError::SubprocessFailed {
            tool: "spirv-cross",
            status_code: Some(1),
            stderr: "bad SPIR-V".into(),
        };
        let s = e.to_string();
        assert!(s.contains("spirv-cross"));
        assert!(s.contains("bad SPIR-V"));
    }

    #[test]
    fn which_path_finds_real_binary_via_probe() {
        // `ls` is always on PATH on Unix; use it as a smoke
        // for the which_path helper without depending on
        // clspv itself.
        #[cfg(unix)]
        {
            let ls = which_path("ls");
            assert!(ls.is_some(), "ls should be findable on unix");
            let ls = ls.unwrap();
            assert!(ls.is_absolute());
            assert!(ls.ends_with("ls"));
        }
    }

    /// End-to-end compile — only runs when both tools are
    /// installed.  Skipped otherwise so `cargo test` on a
    /// fresh workstation stays green.
    #[test]
    fn end_to_end_compile_smoke_when_toolchain_available() {
        let bridge = match ClspvBridge::from_path() {
            Ok(b) => b,
            Err(ClspvError::ToolchainMissing { .. }) => {
                eprintln!("skipping end-to-end: clspv/spirv-cross not installed");
                return;
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        };
        // Trivial kernel — no image sampler, no subgroup ops.
        let src = "__kernel void addone(__global float* a) {\n\
                   size_t i = get_global_id(0);\n\
                   a[i] += 1.0f;\n\
                   }\n";
        let wgsl = bridge.compile(src).expect("compile trivial kernel");
        assert!(
            wgsl.contains("@compute") || wgsl.contains("var<storage"),
            "expected WGSL shader body, got: {wgsl}"
        );
    }
}
