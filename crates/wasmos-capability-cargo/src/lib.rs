//! ADR-0035 Phase-1 Cargo capability.
//!
//! Turns an argv-shaped `cargo <subcommand> [args…]` invocation into
//! an [`wasmos_exec_broker::ExecutionRequirement`] and runs it through
//! a broker. The capability code deliberately contains no reference to
//! Firecracker, Fly, GCP, or any other provider — the broker chooses.
//!
//! Later follow-ons extend this crate with:
//!
//! - Smarter network-policy inference (`cargo check --offline` →
//!   `NetworkPolicy::Offline`, otherwise `CargoStandard`).
//! - Workspace-aware `cwd` resolution.
//! - Toolchain inference (`rust-toolchain.toml` → specific toolchain
//!   constraint).
//!
//! Phase 1 just picks sensible defaults.

use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

use wasmos_exec_broker::{
    Architecture, Broker, BrokerError, Execution, ExecutionRequirement,
    Invocation, NetworkPolicy, Resources, RuntimeKind, WorkerLease,
    EnvironmentReq,
};

/// Track E — generated bindings for `tegmentum:cargo@0.1.0`.
/// Exposes `tegmentum::cargo::build::{Operation, BuildRequest,
/// BuildResult, BuildError}` as Rust types. A WIT-driven consumer
/// imports from this module.
pub mod wit_bindings;

/// Track E-full — host-side BuildService trait + CargoBuildBridge
/// implementation that routes a WIT BuildRequest through the
/// existing CargoCapability.
pub mod build_service;

/// A Cargo invocation plus the broker it should run against.
pub struct CargoCapability {
    broker: Arc<Broker>,
}

impl CargoCapability {
    pub fn new(broker: Arc<Broker>) -> Self {
        Self { broker }
    }

    /// Translate an invocation (which must have `cargo` as `argv[0]`)
    /// into an execution and start it. The returned [`CargoRun`]
    /// bundles the lease with the execution so callers release in
    /// one go.
    ///
    /// Emits a `command_resolution_ms` span (brief §29) covering
    /// the argv validation + requirement derivation. Broker's own
    /// `broker_acquire_ms` + `worker_start_ms` spans arrive from
    /// inside its calls.
    pub async fn invoke(
        &self,
        invocation: Invocation,
    ) -> Result<CargoRun, CargoError> {
        let resolution_start = std::time::Instant::now();
        validate_cargo_argv(&invocation.argv)?;
        let requirement = Self::requirement_for(&invocation);
        tracing::info!(
            stage = "command_resolution",
            elapsed_ms = resolution_start.elapsed().as_millis() as u64,
            subcommand = ?invocation.argv.get(1),
            "cargo capability: argv resolved to requirement",
        );

        let lease = self.broker.acquire(&requirement).await?;
        let execution = self.broker.execute(&lease, invocation).await?;

        Ok(CargoRun {
            broker: Arc::clone(&self.broker),
            lease: Some(lease),
            execution,
            execution_started_at: std::time::Instant::now(),
        })
    }

    /// Build the requirement from an invocation. Public so tooling
    /// (e.g. `wasmos-cargo-cli --dry-run`) can show what the
    /// capability intends to ask for.
    pub fn requirement_for(invocation: &Invocation) -> ExecutionRequirement {
        let network = infer_network_policy(&invocation.argv);
        ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network,
            ttl: Duration::from_secs(15 * 60),
        }
    }
}

/// A live cargo execution: an [`Execution`] stream plus the lease to
/// release when the caller is done. Dropping without calling
/// [`CargoRun::release`] still releases on `Drop`, best-effort,
/// through tokio's current-thread handle.
pub struct CargoRun {
    broker: Arc<Broker>,
    lease: Option<WorkerLease>,
    pub execution: Execution,
    /// Set when the broker's `execute` returned. The caller uses
    /// [`CargoRun::mark_execution_finished`] when the terminal
    /// event arrives, which emits the `execution_ms` metric span.
    execution_started_at: std::time::Instant,
}

impl CargoRun {
    pub fn lease(&self) -> Option<&WorkerLease> {
        self.lease.as_ref()
    }

    /// Caller signals that the terminal `ExecutionEvent` arrived.
    /// Emits the `execution_ms` metric (brief §29) scoped to this
    /// run's lease + provider.
    pub fn mark_execution_finished(&self, exit_code: Option<i32>) {
        let elapsed_ms = self.execution_started_at.elapsed().as_millis() as u64;
        let (lease_display, provider) = match &self.lease {
            Some(l) => (l.lease_id.to_string(), l.provider.clone()),
            None => ("<released>".into(), "<released>".into()),
        };
        tracing::info!(
            stage = "execution",
            elapsed_ms,
            provider = %provider,
            lease = %lease_display,
            exit_code = ?exit_code,
            "cargo execution complete",
        );
    }

    /// Explicit release — preferred over the Drop fallback.
    pub async fn release(mut self) -> Result<(), CargoError> {
        if let Some(lease) = self.lease.take() {
            self.broker.release(lease).await?;
        }
        Ok(())
    }
}

impl Drop for CargoRun {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            // Best-effort async release on drop. If no runtime
            // handle is available we silently skip — the leading
            // async-call-site path (release()) is still the
            // recommended one.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let broker = Arc::clone(&self.broker);
                handle.spawn(async move {
                    let _ = broker.release(lease).await;
                });
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum CargoError {
    #[error("cargo capability: argv must start with \"cargo\" (got {0:?})")]
    NotCargo(String),
    #[error("cargo capability: argv is empty")]
    EmptyArgv,
    #[error(transparent)]
    Broker(#[from] BrokerError),
}

fn validate_cargo_argv(argv: &[String]) -> Result<(), CargoError> {
    let first = argv.first().ok_or(CargoError::EmptyArgv)?;
    // Accept bare `cargo`, `/usr/bin/cargo`, `~/.cargo/bin/cargo`, …
    let basename = std::path::Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| first.clone());
    if basename != "cargo" {
        return Err(CargoError::NotCargo(first.clone()));
    }
    Ok(())
}

/// Phase-1 network inference. The capability states what it NEEDS,
/// and a provider that offers stricter enforcement will satisfy a
/// looser need. Conservative:
/// - `--offline` anywhere in argv → `Offline` (user is explicit)
/// - everything else → `CargoStandard`
///
/// We deliberately DO NOT guess at Offline for `cargo fmt`,
/// `--version`, etc. — a subcommand that *could* run offline will
/// still succeed under `CargoStandard`, and over-asking for Offline
/// causes the broker to reject providers that can't enforce it.
fn infer_network_policy(argv: &[String]) -> NetworkPolicy {
    if argv.iter().any(|a| a == "--offline") {
        return NetworkPolicy::Offline;
    }
    NetworkPolicy::CargoStandard
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn accepts_bare_cargo() {
        validate_cargo_argv(&argv(&["cargo", "build"])).unwrap();
    }

    #[test]
    fn accepts_full_path_to_cargo() {
        validate_cargo_argv(&argv(&["/usr/local/bin/cargo", "test"])).unwrap();
    }

    #[test]
    fn rejects_non_cargo() {
        let e = validate_cargo_argv(&argv(&["rustc", "--version"])).unwrap_err();
        assert!(matches!(e, CargoError::NotCargo(_)));
    }

    #[test]
    fn rejects_empty() {
        let e = validate_cargo_argv(&[]).unwrap_err();
        assert!(matches!(e, CargoError::EmptyArgv));
    }

    #[test]
    fn offline_flag_triggers_offline_policy() {
        let policy = infer_network_policy(&argv(&["cargo", "build", "--offline"]));
        assert!(matches!(policy, NetworkPolicy::Offline));
    }

    #[test]
    fn fmt_defaults_cargo_standard() {
        // No special-case for `fmt`/`--version` — needs are
        // satisfied under CargoStandard too, and avoiding the
        // over-ask keeps non-enforcing providers in play.
        let policy = infer_network_policy(&argv(&["cargo", "fmt"]));
        assert!(matches!(policy, NetworkPolicy::CargoStandard));
    }

    #[test]
    fn build_defaults_cargo_standard() {
        let policy = infer_network_policy(&argv(&["cargo", "build", "--release"]));
        assert!(matches!(policy, NetworkPolicy::CargoStandard));
    }
}
