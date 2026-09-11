//! Core-module optimization abstraction (§11, §22, §50).
//!
//! Every embedded core module can be optionally handed to a
//! `CoreOptimizer` before the component is re-emitted. Two
//! implementations ship: `NoopCoreOptimizer` (default) and
//! `ExternalCoreOptimizer` (invokes `wasm-opt` or an equivalent as a
//! subprocess). Binaryen is deliberately not a mandatory library
//! dependency (§22).
//!
//! Optimized modules are validated with `wasmparser` before replacing
//! the original bytes — no unvalidated output ever lands in the IR.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::ir::Component;
use crate::verify::validate_binary;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CoreOptLevel {
    #[default]
    O0,
    O1,
    O2,
    O3,
    O4,
    Os,
    Oz,
}

impl CoreOptLevel {
    pub fn as_flag(self) -> &'static str {
        match self {
            CoreOptLevel::O0 => "-O0",
            CoreOptLevel::O1 => "-O1",
            CoreOptLevel::O2 => "-O2",
            CoreOptLevel::O3 => "-O3",
            CoreOptLevel::O4 => "-O4",
            CoreOptLevel::Os => "-Os",
            CoreOptLevel::Oz => "-Oz",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreOptConfig {
    pub level: CoreOptLevel,
    pub extra_args: Vec<String>,
}

impl Default for CoreOptConfig {
    fn default() -> Self {
        Self {
            level: CoreOptLevel::O2,
            extra_args: Vec::new(),
        }
    }
}

pub trait CoreOptimizer {
    fn name(&self) -> &'static str;
    fn optimize(&self, module: &[u8], cfg: &CoreOptConfig) -> Result<Vec<u8>>;
}

// ============================================================================
// No-op implementation
// ============================================================================

pub struct NoopCoreOptimizer;

impl CoreOptimizer for NoopCoreOptimizer {
    fn name(&self) -> &'static str {
        "noop"
    }
    fn optimize(&self, module: &[u8], _cfg: &CoreOptConfig) -> Result<Vec<u8>> {
        Ok(module.to_vec())
    }
}

// ============================================================================
// External subprocess (wasm-opt et al.)
// ============================================================================

pub struct ExternalCoreOptimizer {
    /// Program name or absolute path. Default: `wasm-opt`.
    pub program: String,
    /// Extra arguments prepended to `<in> -o <out>`.
    pub extra_args: Vec<String>,
}

impl ExternalCoreOptimizer {
    pub fn wasm_opt() -> Self {
        Self {
            program: "wasm-opt".to_string(),
            extra_args: vec!["--enable-bulk-memory".to_string()],
        }
    }
}

impl CoreOptimizer for ExternalCoreOptimizer {
    fn name(&self) -> &'static str {
        "external"
    }

    fn optimize(&self, module: &[u8], cfg: &CoreOptConfig) -> Result<Vec<u8>> {
        // Write the input to a temp file. wasm-opt supports stdio via
        // `-` for input and `-o -` for output, but not every impl
        // does; temp files are the safe default.
        let tmp_in = temp_path("component-opt-in", "wasm")?;
        let tmp_out = temp_path("component-opt-out", "wasm")?;
        std::fs::write(&tmp_in, module).with_context(|| {
            format!("failed to write core-opt input to {}", tmp_in.display())
        })?;
        let _guard = TempCleanup {
            paths: vec![tmp_in.clone(), tmp_out.clone()],
        };

        let mut cmd = Command::new(&self.program);
        for a in &self.extra_args {
            cmd.arg(a);
        }
        for a in &cfg.extra_args {
            cmd.arg(a);
        }
        cmd.arg(cfg.level.as_flag())
            .arg(&tmp_in)
            .arg("-o")
            .arg(&tmp_out);

        cmd.stdin(Stdio::null());
        cmd.stderr(Stdio::piped());
        cmd.stdout(Stdio::piped());

        let out = cmd.output().with_context(|| {
            format!(
                "failed to spawn `{}` — is it on PATH? Install with `brew install binaryen` \
                 or set --core-opt-cmd",
                self.program
            )
        })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "core-opt `{}` exited with {}: {}",
                self.program,
                out.status,
                stderr.trim()
            );
        }

        let optimized = std::fs::read(&tmp_out).with_context(|| {
            format!(
                "core-opt succeeded but did not write output at {}",
                tmp_out.display()
            )
        })?;

        // Sanity-check: it must still be a valid core module.
        validate_binary(&optimized).with_context(|| {
            format!(
                "core-opt output failed re-validation (input was {} bytes, output {} bytes)",
                module.len(),
                optimized.len()
            )
        })?;

        Ok(optimized)
    }
}

// ============================================================================
// Runner
// ============================================================================

#[derive(Debug, Default, Clone)]
pub struct CoreOptStats {
    pub modules_touched: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

pub fn optimize_all_modules(
    c: &mut Component,
    optimizer: &dyn CoreOptimizer,
    cfg: &CoreOptConfig,
) -> Result<CoreOptStats> {
    let mut stats = CoreOptStats::default();
    for (id, module) in c.core_modules.iter_mut() {
        let before = module.bytes.len();
        // For byte-identical modules that will be deduped later, we'd
        // otherwise re-optimize the same input N times. Simple guard:
        // remember the hashes we've optimized so far.
        //
        // (Deferred until we have a shared hash cache — for now the
        // usual sequence is `module-dedup` before `core-opt`.)
        let optimized = optimizer.optimize(&module.bytes, cfg).with_context(|| {
            format!("core-opt failed on core module {id:?}")
        })?;
        let _ = id;
        stats.modules_touched += 1;
        stats.bytes_before += before;
        stats.bytes_after += optimized.len();
        module.bytes = optimized;
    }
    Ok(stats)
}

// ============================================================================
// Small temp-file helpers (avoid pulling in `tempfile`)
// ============================================================================

fn temp_path(tag: &str, ext: &str) -> Result<PathBuf> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut rng = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    // Cheap xorshift so successive calls in the same second don't collide.
    rng ^= rng.wrapping_mul(0x9e3779b97f4a7c15);
    let path = base.join(format!(
        "{tag}-{pid}-{r:x}.{ext}",
        pid = std::process::id(),
        r = rng
    ));
    // Make sure the parent dir exists (temp_dir usually does; be safe).
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to ensure temp directory {} exists",
                parent.display()
            )
        })?;
    }
    // Touch it so the caller knows the path is reserved.
    {
        let mut f = std::fs::File::create(&path)
            .with_context(|| format!("failed to reserve temp path {}", path.display()))?;
        let _ = f.write_all(b"");
    }
    Ok(path)
}

struct TempCleanup {
    paths: Vec<PathBuf>,
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = std::fs::remove_file(p);
        }
    }
}
