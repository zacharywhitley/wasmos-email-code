//! The [`Z3Runner`] seam.
//!
//! An adapter that feeds an SMT-LIB2 script to a z3 process and
//! returns its stdout. Splitting this out of [`crate::Z3Solver`]
//! is deliberate: the solver's encoder + decoder unit-test
//! against [`MockZ3Runner`], the integration path uses
//! [`SubprocessZ3Runner`] when a native `z3` is on PATH, and the
//! canonical FC-0032 §60 wiring uses [`crate::WasmosZ3Runner`]
//! (feature = `"wasmos-runtime"`).

use std::time::Duration;

/// Runtime failure produced by a runner. The `Solver` impl maps
/// this to `SolverError::Runtime`.
#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    /// The runner could not start the solver (binary missing,
    /// component load failed, etc.).
    #[error("z3 runner could not start: {0}")]
    Start(String),
    /// The solver produced output the runner failed to capture.
    #[error("z3 runner failed while executing: {0}")]
    Execution(String),
    /// The solver exceeded the runner's wall-clock ceiling.
    /// Distinct from an SMT `unknown` — the decoder never sees
    /// output.
    #[error("z3 runner timed out after {0:?}")]
    Timeout(Duration),
}

/// A z3 execution seam. Given an SMT-LIB2 script, return the
/// solver's stdout as a UTF-8 string (z3 emits ASCII).
pub trait Z3Runner: Send + Sync {
    /// Run z3 against `script` with `timeout`. Implementations
    /// MUST enforce the timeout — a runner that hangs blocks the
    /// verifier + starves the generation store.
    fn run(&self, script: &str, timeout: Duration) -> Result<String, RunnerError>;

    /// Identity string that will surface on
    /// [`security_model_verifier::VerificationEvidence`]. Should
    /// name the backend + version (e.g. `"z3-wasm@4.13.0"`).
    fn identity(&self) -> String;
}

/// Test-fixture runner. Returns a fixed script on every call.
/// The `identity` is caller-supplied so tests can pin the
/// solver-identity string on evidence.
#[derive(Debug, Clone)]
pub struct MockZ3Runner {
    /// The output every `run` call returns.
    pub output: String,
    /// The identity string.
    pub id: String,
    /// If set, the next `run` call returns this error instead.
    pub error: Option<String>,
}

impl MockZ3Runner {
    /// New runner that returns `output` and identifies as `id`.
    pub fn new(output: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            id: id.into(),
            error: None,
        }
    }

    /// New runner that fails every `run` with the given message.
    pub fn failing(id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            output: String::new(),
            id: id.into(),
            error: Some(message.into()),
        }
    }
}

impl Z3Runner for MockZ3Runner {
    fn run(&self, _script: &str, _timeout: Duration) -> Result<String, RunnerError> {
        if let Some(msg) = &self.error {
            return Err(RunnerError::Execution(msg.clone()));
        }
        Ok(self.output.clone())
    }
    fn identity(&self) -> String {
        self.id.clone()
    }
}

/// A runner that spawns a native `z3` binary from PATH. Useful
/// in local dev + CI where installing z3 is easier than
/// building the wasm component. NOT the FC-0032 §60 canonical
/// wiring — that is [`crate::WasmosZ3Runner`].
#[derive(Debug, Clone)]
pub struct SubprocessZ3Runner {
    binary: String,
}

impl SubprocessZ3Runner {
    /// New runner using `binary` (typically `"z3"`).
    pub fn new(binary: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
        }
    }
}

impl Default for SubprocessZ3Runner {
    fn default() -> Self {
        Self::new("z3")
    }
}

impl Z3Runner for SubprocessZ3Runner {
    fn run(&self, script: &str, timeout: Duration) -> Result<String, RunnerError> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new(&self.binary)
            .arg("-in") // read SMT-LIB from stdin
            .arg(format!("-T:{}", timeout.as_secs().max(1)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| RunnerError::Start(format!("spawn `{}`: {e}", self.binary)))?;

        {
            let stdin = child.stdin.as_mut().ok_or_else(|| {
                RunnerError::Execution("z3 subprocess did not expose stdin".into())
            })?;
            stdin
                .write_all(script.as_bytes())
                .map_err(|e| RunnerError::Execution(format!("stdin write: {e}")))?;
        }

        let out = child
            .wait_with_output()
            .map_err(|e| RunnerError::Execution(format!("wait: {e}")))?;
        if !out.status.success() && out.stdout.is_empty() {
            return Err(RunnerError::Execution(format!(
                "z3 exited with status {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    fn identity(&self) -> String {
        format!("z3-subprocess:{}", self.binary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_runner_returns_fixed_output() {
        let r = MockZ3Runner::new("unsat\n", "mock@1");
        assert_eq!(r.run("(check-sat)", Duration::from_secs(1)).unwrap(), "unsat\n");
        assert_eq!(r.identity(), "mock@1");
    }

    #[test]
    fn mock_runner_failing_variant_returns_execution_error() {
        let r = MockZ3Runner::failing("mock@1", "boom");
        assert!(matches!(
            r.run("", Duration::from_secs(1)),
            Err(RunnerError::Execution(_))
        ));
    }

    #[test]
    fn subprocess_runner_start_error_when_binary_missing() {
        let r = SubprocessZ3Runner::new("this-binary-does-not-exist-fc0032");
        let err = r.run("(check-sat)", Duration::from_secs(1)).unwrap_err();
        assert!(matches!(err, RunnerError::Start(_)));
    }

    #[test]
    fn subprocess_runner_identity_includes_binary() {
        let r = SubprocessZ3Runner::new("myz3");
        assert!(r.identity().contains("myz3"));
    }
}
