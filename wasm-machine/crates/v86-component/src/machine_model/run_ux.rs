//! R1 — Run UX: the CLI projection over the substrate.
//!
//! The CLI is a projection over the substrate, not a second
//! execution model.
//!
//! Pipeline:
//!   user input
//!     → machine resolution (name, path, bundle, machine_id)
//!     → deployment admission
//!     → materialization
//!     → runner selection (local or remote)
//!     → instance report

use super::artifact_ref::*;
use super::machine_spec::*;
use super::deployment::*;
use super::deploy_plan::*;
use super::local_store::LocalStore;
use super::local_runner::*;
use super::remote_runner;
use super::bundle;

// ================================================================
// Machine source — how the user specifies what to run
// ================================================================

/// How the user identifies a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineSource {
    /// By name (resolved via store named refs).
    Name(String),
    /// By machine_id (digest).
    Id(String),
    /// By path to a manifest JSON file.
    ManifestPath(String),
    /// By path to a .wmachine bundle.
    BundlePath(String),
}

/// Parse a user-supplied machine argument into a MachineSource.
pub fn parse_machine_source(arg: &str) -> MachineSource {
    if arg.starts_with("blake3:") || arg.starts_with("sha256:") {
        MachineSource::Id(arg.into())
    } else if arg.ends_with(".wmachine") {
        MachineSource::BundlePath(arg.into())
    } else if arg.ends_with(".json") {
        MachineSource::ManifestPath(arg.into())
    } else {
        MachineSource::Name(arg.into())
    }
}

// ================================================================
// Target selection
// ================================================================

/// How the user specifies where to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    /// Local (default).
    Local,
    /// Remote via SSH.
    Ssh(String),
    /// Cloud target.
    Cloud { kind: TargetKind, identifier: String },
}

/// Parse a --target argument.
pub fn parse_target(arg: &str) -> TargetSpec {
    if arg == "local" || arg.is_empty() {
        TargetSpec::Local
    } else if let Some(host) = arg.strip_prefix("ssh://") {
        TargetSpec::Ssh(host.into())
    } else if let Some(app) = arg.strip_prefix("fly://") {
        TargetSpec::Cloud { kind: TargetKind::Fly, identifier: app.into() }
    } else if let Some(id) = arg.strip_prefix("ec2://") {
        TargetSpec::Cloud { kind: TargetKind::Ec2, identifier: id.into() }
    } else if let Some(app) = arg.strip_prefix("cloudflare://") {
        TargetSpec::Cloud { kind: TargetKind::Cloudflare, identifier: app.into() }
    } else if let Some(job) = arg.strip_prefix("nomad://") {
        TargetSpec::Cloud { kind: TargetKind::Nomad, identifier: job.into() }
    } else if let Some(ns) = arg.strip_prefix("k8s://") {
        TargetSpec::Cloud { kind: TargetKind::Kubernetes, identifier: ns.into() }
    } else if let Some(r#ref) = arg.strip_prefix("smol://") {
        TargetSpec::Cloud { kind: TargetKind::Smol, identifier: r#ref.into() }
    } else {
        // Treat as SSH host if no scheme
        TargetSpec::Ssh(arg.into())
    }
}

/// Build a DeploymentTarget from a TargetSpec.
fn build_target(spec: &TargetSpec) -> DeploymentTarget {
    match spec {
        TargetSpec::Local => DeploymentTarget {
            kind: TargetKind::Local,
            resources: ResourceRequirements::developer(),
            trust_policy: TrustPolicy::development(),
            placement: PlacementPolicy::default(),
            config: std::collections::BTreeMap::new(),
        },
        TargetSpec::Ssh(host) => {
            let mut config = std::collections::BTreeMap::new();
            config.insert("host".into(), host.clone());
            DeploymentTarget {
                kind: TargetKind::Ssh,
                resources: ResourceRequirements::developer(),
                trust_policy: TrustPolicy::standard(),
                placement: PlacementPolicy::default(),
                config,
            }
        }
        TargetSpec::Cloud { kind, identifier } => {
            let mut config = std::collections::BTreeMap::new();
            config.insert("identifier".into(), identifier.clone());
            DeploymentTarget {
                kind: *kind,
                resources: ResourceRequirements::developer(),
                trust_policy: TrustPolicy::strict(),
                placement: PlacementPolicy::default(),
                config,
            }
        }
    }
}

// ================================================================
// Run options
// ================================================================

/// Options for a run invocation.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Machine source.
    pub machine: MachineSource,
    /// Target specification.
    pub target: TargetSpec,
    /// Dry run: emit plan, do not execute.
    pub dry_run: bool,
    /// JSON output mode.
    pub json: bool,
}

// ================================================================
// Run result
// ================================================================

/// Structured result of a run invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RunResult {
    /// Machine identity.
    pub machine_id: String,
    /// Machine name.
    pub machine_name: String,
    /// Target kind.
    pub target: String,
    /// Whether this was a dry run.
    pub dry_run: bool,
    /// Plan status.
    pub plan_status: String,
    /// Instance outcome (if executed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceSummary>,
    /// Diagnostics for the operator.
    pub diagnostics: Vec<String>,
}

/// Summary of an executed instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstanceSummary {
    pub status: String,
    pub exit_code: Option<i32>,
    pub stdout_lines: usize,
    pub stderr_lines: usize,
}

// ================================================================
// Resolve errors
// ================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// Machine not found.
    MachineNotFound { source: String },
    /// Admission denied.
    AdmissionDenied { diagnostics: Vec<String> },
    /// Materialization failed.
    MaterializationFailed { detail: String },
    /// Execution failed.
    ExecutionFailed { detail: String },
}

impl RunError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MachineNotFound { .. } => "machine_not_found",
            Self::AdmissionDenied { .. } => "admission_denied",
            Self::MaterializationFailed { .. } => "materialization_failed",
            Self::ExecutionFailed { .. } => "execution_failed",
        }
    }
}

// ================================================================
// Machine resolution
// ================================================================

/// Resolve a MachineSource to a MachineSpec.
pub fn resolve_machine(
    source: &MachineSource,
    store: &LocalStore,
    loader: &dyn Fn(&str) -> Option<MachineSpec>,
) -> Result<MachineSpec, RunError> {
    match source {
        MachineSource::Name(name) => {
            // Try named ref first
            if let Some(id) = store.resolve_ref(name) {
                if let Some(spec) = store.get_machine(id) {
                    return Ok(spec.clone());
                }
            }
            // Try direct machine lookup by name
            for (_, mname) in store.list_machines() {
                if mname == name {
                    // Found by name scan — but we need the full spec
                    // The list_machines returns (&id, &name), re-fetch
                }
            }
            Err(RunError::MachineNotFound { source: name.clone() })
        }
        MachineSource::Id(id) => {
            store.get_machine(id)
                .cloned()
                .ok_or_else(|| RunError::MachineNotFound { source: id.clone() })
        }
        MachineSource::ManifestPath(path) => {
            loader(path).ok_or_else(|| RunError::MachineNotFound { source: path.clone() })
        }
        MachineSource::BundlePath(path) => {
            loader(path).ok_or_else(|| RunError::MachineNotFound { source: path.clone() })
        }
    }
}

// ================================================================
// Run pipeline
// ================================================================

/// Execute the full run pipeline.
///
/// This is the top-level entry point that the CLI calls.
/// It resolves, plans, materializes, and runs — or stops
/// at any point with actionable diagnostics.
pub fn run<R, M>(
    options: &RunOptions,
    store: &mut LocalStore,
    policy: &DeploymentPolicy,
    loader: &dyn Fn(&str) -> Option<MachineSpec>,
    materializer: M,
    executor: R,
) -> Result<RunResult, RunError>
where
    M: Fn(&mut LocalStore, &[PlanArtifact]) -> Vec<String>,
    R: FnOnce(&LaunchConfig) -> (i32, String, String, InstanceMeta),
{
    // Step 1: Resolve machine
    let spec = resolve_machine(&options.machine, store, loader)?;

    // Step 2: Build target
    let target = build_target(&options.target);

    // Step 3: Admission
    let plan = plan_deployment(&spec, &target, policy);

    let machine_id = plan.machine_id.clone();
    let machine_name = plan.machine_name.clone();
    let target_name = target.kind.name().to_string();

    // Check admission
    if plan.status != PlanStatus::Admitted {
        let diagnostics = plan.decisions.iter()
            .filter(|d| d.result == DecisionResult::Deny)
            .map(|d| format!("{}: {}", d.check, d.detail))
            .collect::<Vec<_>>();

        if options.dry_run {
            return Ok(RunResult {
                machine_id,
                machine_name,
                target: target_name,
                dry_run: true,
                plan_status: format!("{:?}", plan.status).to_lowercase(),
                instance: None,
                diagnostics,
            });
        }

        return Err(RunError::AdmissionDenied { diagnostics });
    }

    // Step 4: Dry run stops here
    if options.dry_run {
        let diagnostics = plan.decisions.iter()
            .map(|d| format!("{}: [{}] {}", d.check, format!("{:?}", d.result).to_lowercase(), d.detail))
            .collect();

        return Ok(RunResult {
            machine_id,
            machine_name,
            target: target_name,
            dry_run: true,
            plan_status: "admitted".into(),
            instance: None,
            diagnostics,
        });
    }

    // Step 5: Materialize
    let missing = materializer(store, &plan.required_artifacts);
    if !missing.is_empty() {
        return Err(RunError::MaterializationFailed {
            detail: format!("{} artifacts missing", missing.len()),
        });
    }

    // Step 6: Execute
    let launch = build_launch_config(&plan);
    let (exit_code, stdout, stderr, meta) = executor(&launch);

    let status = if exit_code == 0 { "completed" } else { "failed" };

    Ok(RunResult {
        machine_id,
        machine_name,
        target: target_name,
        dry_run: false,
        plan_status: "admitted".into(),
        instance: Some(InstanceSummary {
            status: status.into(),
            exit_code: Some(exit_code),
            stdout_lines: stdout.lines().count(),
            stderr_lines: stderr.lines().count(),
        }),
        diagnostics: Vec::new(),
    })
}

// ================================================================
// Output formatting
// ================================================================

/// Format a RunResult as human-readable output.
pub fn format_human(result: &RunResult) -> String {
    let mut lines = Vec::new();

    lines.push(format!("machine: {} ({})", result.machine_name, result.machine_id));
    lines.push(format!("target: {}", result.target));
    lines.push(format!("plan: {}", result.plan_status));

    if result.dry_run {
        lines.push("mode: dry-run (no execution)".into());
    }

    if let Some(ref inst) = result.instance {
        lines.push(format!("status: {}", inst.status));
        if let Some(code) = inst.exit_code {
            lines.push(format!("exit_code: {}", code));
        }
        lines.push(format!("stdout: {} lines", inst.stdout_lines));
        lines.push(format!("stderr: {} lines", inst.stderr_lines));
    }

    if !result.diagnostics.is_empty() {
        lines.push("diagnostics:".into());
        for d in &result.diagnostics {
            lines.push(format!("  {}", d));
        }
    }

    lines.join("\n")
}

/// Format a RunResult as JSON.
pub fn format_json(result: &RunResult) -> String {
    serde_json::to_string_pretty(result).unwrap_or_default()
}

/// Format an error as human-readable diagnostics.
pub fn format_error(err: &RunError) -> String {
    match err {
        RunError::MachineNotFound { source } =>
            format!("machine not found: {}\n\nTry:\n  webmachine machine list\n  webmachine bundle ingest <bundle>", source),
        RunError::AdmissionDenied { diagnostics } => {
            let mut lines = vec!["admission denied:".into()];
            for d in diagnostics {
                lines.push(format!("  {}", d));
            }
            lines.push(String::new());
            lines.push("Check machine requirements against target resources.".into());
            lines.join("\n")
        }
        RunError::MaterializationFailed { detail } =>
            format!("materialization failed: {}\n\nTry:\n  webmachine bundle hydrate <bundle>", detail),
        RunError::ExecutionFailed { detail } =>
            format!("execution failed: {}", detail),
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> LocalStore {
        let mut store = LocalStore::new();
        let mut spec = developer_spec("my-machine");
        spec.seal();
        let id = spec.machine_id.clone();
        store.put_machine(&spec);
        store.set_ref("my-machine", &id);
        store
    }

    fn test_policy() -> DeploymentPolicy {
        let mut p = DeploymentPolicy::local_dev();
        p.supported_targets.push(TargetKind::Ssh);
        p
    }

    fn test_loader(path: &str) -> Option<MachineSpec> {
        if path.ends_with("test.json") || path.ends_with("test.wmachine") {
            let mut spec = developer_spec("loaded-machine");
            spec.seal();
            Some(spec)
        } else {
            None
        }
    }

    fn ok_materializer(_store: &mut LocalStore, _: &[PlanArtifact]) -> Vec<String> {
        Vec::new()
    }

    fn ok_executor(_launch: &LaunchConfig) -> (i32, String, String, InstanceMeta) {
        (0, "machine booted\nready\n".into(), String::new(), InstanceMeta {
            pid: 12345,
            start_time: "2026-04-25T00:00:00Z".into(),
            duration_ms: 100,
        })
    }

    // ---- R1.1: resolves machine from name, path, bundle, or id ----

    #[test]
    fn r1_1_resolve_by_name() {
        let store = test_store();
        let source = parse_machine_source("my-machine");
        assert_eq!(source, MachineSource::Name("my-machine".into()));

        let spec = resolve_machine(&source, &store, &test_loader).unwrap();
        assert_eq!(spec.name, "my-machine");
    }

    #[test]
    fn r1_1_resolve_by_id() {
        let store = test_store();
        let id = store.resolve_ref("my-machine").unwrap().to_string();
        let source = parse_machine_source(&id);
        assert!(matches!(source, MachineSource::Id(_)));

        let spec = resolve_machine(&source, &store, &test_loader).unwrap();
        assert_eq!(spec.name, "my-machine");
    }

    #[test]
    fn r1_1_resolve_by_manifest_path() {
        let store = test_store();
        let source = parse_machine_source("machines/test.json");
        assert_eq!(source, MachineSource::ManifestPath("machines/test.json".into()));

        let spec = resolve_machine(&source, &store, &test_loader).unwrap();
        assert_eq!(spec.name, "loaded-machine");
    }

    #[test]
    fn r1_1_resolve_by_bundle_path() {
        let store = test_store();
        let source = parse_machine_source("machines/test.wmachine");
        assert_eq!(source, MachineSource::BundlePath("machines/test.wmachine".into()));

        let spec = resolve_machine(&source, &store, &test_loader).unwrap();
        assert_eq!(spec.name, "loaded-machine");
    }

    #[test]
    fn r1_1_not_found() {
        let store = test_store();
        let source = parse_machine_source("nonexistent");
        let err = resolve_machine(&source, &store, &test_loader).unwrap_err();
        assert_eq!(err.code(), "machine_not_found");
    }

    // ---- R1.2: defaults to local target ----

    #[test]
    fn r1_2_default_local() {
        let target = parse_target("");
        assert_eq!(target, TargetSpec::Local);

        let target = parse_target("local");
        assert_eq!(target, TargetSpec::Local);
    }

    // ---- R1.3: --target selects plan path ----

    #[test]
    fn r1_3_ssh_target() {
        let target = parse_target("ssh://host01");
        assert_eq!(target, TargetSpec::Ssh("host01".into()));
    }

    #[test]
    fn r1_3_cloud_target() {
        let target = parse_target("fly://my-app");
        assert_eq!(target, TargetSpec::Cloud {
            kind: TargetKind::Fly,
            identifier: "my-app".into(),
        });
    }

    #[test]
    fn r1_3_bare_host_is_ssh() {
        let target = parse_target("host01.example.com");
        assert_eq!(target, TargetSpec::Ssh("host01.example.com".into()));
    }

    // ---- R1.4: --dry-run emits plan without executing ----

    #[test]
    fn r1_4_dry_run_admitted() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: true,
            json: false,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer, |_| panic!("should not execute in dry run")).unwrap();

        assert!(result.dry_run);
        assert_eq!(result.plan_status, "admitted");
        assert!(result.instance.is_none());
    }

    #[test]
    fn r1_4_dry_run_denied() {
        let mut store = test_store();
        let mut policy = test_policy();
        policy.allow_network = false; // deny network

        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: true,
            json: false,
        };

        let result = run(&options, &mut store, &policy, &test_loader,
            ok_materializer, |_| panic!("should not execute")).unwrap();

        assert!(result.dry_run);
        assert_eq!(result.plan_status, "denied");
        assert!(!result.diagnostics.is_empty());
    }

    // ---- R1.5: failed admission prints actionable diagnostics ----

    #[test]
    fn r1_5_admission_denied_diagnostics() {
        let mut store = test_store();
        let mut policy = test_policy();
        policy.allow_network = false;

        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: false,
        };

        let err = run(&options, &mut store, &policy, &test_loader,
            ok_materializer, ok_executor).unwrap_err();

        assert_eq!(err.code(), "admission_denied");

        let msg = format_error(&err);
        assert!(msg.contains("admission denied"));
        assert!(msg.contains("network"));
    }

    #[test]
    fn r1_5_not_found_diagnostics() {
        let err = RunError::MachineNotFound { source: "ghost".into() };
        let msg = format_error(&err);
        assert!(msg.contains("machine not found"));
        assert!(msg.contains("ghost"));
        assert!(msg.contains("webmachine"));
    }

    // ---- R1.6: --json emits stable structured result ----

    #[test]
    fn r1_6_json_output() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: true,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer, ok_executor).unwrap();

        let json = format_json(&result);
        let parsed: RunResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.machine_name, "my-machine");
        assert_eq!(parsed.plan_status, "admitted");
        assert!(parsed.instance.is_some());
    }

    #[test]
    fn r1_6_json_roundtrip() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: true,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer, ok_executor).unwrap();

        let j1 = format_json(&result);
        let parsed: RunResult = serde_json::from_str(&j1).unwrap();
        let j2 = format_json(&parsed);
        assert_eq!(j1, j2);
    }

    // ---- R1.7: human output separates streams ----

    #[test]
    fn r1_7_human_format_readable() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: false,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer, ok_executor).unwrap();

        let output = format_human(&result);
        assert!(output.contains("machine:"));
        assert!(output.contains("my-machine"));
        assert!(output.contains("target: local"));
        assert!(output.contains("status: completed"));
        assert!(output.contains("exit_code: 0"));
        assert!(output.contains("stdout: 2 lines"));
    }

    #[test]
    fn r1_7_human_format_not_json() {
        let result = RunResult {
            machine_id: "blake3:abc".into(),
            machine_name: "test".into(),
            target: "local".into(),
            dry_run: false,
            plan_status: "admitted".into(),
            instance: Some(InstanceSummary {
                status: "completed".into(),
                exit_code: Some(0),
                stdout_lines: 1,
                stderr_lines: 0,
            }),
            diagnostics: Vec::new(),
        };

        let human = format_human(&result);
        assert!(serde_json::from_str::<serde_json::Value>(&human).is_err());
    }

    // ---- R1.8: instance preserves machine_id, target, exit_status ----

    #[test]
    fn r1_8_preserves_identity() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: false,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer, ok_executor).unwrap();

        assert!(!result.machine_id.is_empty());
        assert_eq!(result.machine_name, "my-machine");
        assert_eq!(result.target, "local");
        assert_eq!(result.instance.as_ref().unwrap().exit_code, Some(0));
    }

    #[test]
    fn r1_8_failed_exit_preserved() {
        let mut store = test_store();
        let options = RunOptions {
            machine: MachineSource::Name("my-machine".into()),
            target: TargetSpec::Local,
            dry_run: false,
            json: false,
        };

        let result = run(&options, &mut store, &test_policy(), &test_loader,
            ok_materializer,
            |_| (1, String::new(), "error\n".into(), InstanceMeta {
                pid: 1, start_time: "t".into(), duration_ms: 10,
            }),
        ).unwrap();

        assert_eq!(result.instance.as_ref().unwrap().status, "failed");
        assert_eq!(result.instance.as_ref().unwrap().exit_code, Some(1));
    }

    // ---- Target parsing coverage ----

    #[test]
    fn parse_all_target_schemes() {
        assert_eq!(parse_target("local"), TargetSpec::Local);
        assert_eq!(parse_target("ssh://h"), TargetSpec::Ssh("h".into()));
        assert_eq!(parse_target("fly://a"), TargetSpec::Cloud { kind: TargetKind::Fly, identifier: "a".into() });
        assert_eq!(parse_target("ec2://i"), TargetSpec::Cloud { kind: TargetKind::Ec2, identifier: "i".into() });
        assert_eq!(parse_target("k8s://n"), TargetSpec::Cloud { kind: TargetKind::Kubernetes, identifier: "n".into() });
        assert_eq!(parse_target("cloudflare://w"), TargetSpec::Cloud { kind: TargetKind::Cloudflare, identifier: "w".into() });
        assert_eq!(parse_target("nomad://j"), TargetSpec::Cloud { kind: TargetKind::Nomad, identifier: "j".into() });
        assert_eq!(parse_target("smol://library/go:latest"), TargetSpec::Cloud { kind: TargetKind::Smol, identifier: "library/go:latest".into() });
    }

    // ---- Source parsing coverage ----

    #[test]
    fn parse_all_source_types() {
        assert_eq!(parse_machine_source("my-app"), MachineSource::Name("my-app".into()));
        assert_eq!(parse_machine_source("blake3:abc"), MachineSource::Id("blake3:abc".into()));
        assert_eq!(parse_machine_source("m.json"), MachineSource::ManifestPath("m.json".into()));
        assert_eq!(parse_machine_source("m.wmachine"), MachineSource::BundlePath("m.wmachine".into()));
    }
}
