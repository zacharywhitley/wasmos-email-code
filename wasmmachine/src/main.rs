//! `wasmmachine` — Campaign II product shell (milestone 1, slice 2).
//!
//! Two commands today: `wasmmachine create <name>` and
//! `wasmmachine start <name>`.
//!
//! - `create` is declarative. It records a machine's durable
//!   identity + desired state (capabilities, startup set) and
//!   its declared authority. It does NOT install software;
//!   realization is a `start`-time concern.
//! - `start` is the reconciliation point. It walks
//!   observe → diff → realize → observe and reports READY only
//!   when every requirement necessary for the declared startup
//!   state has been observed. It never flips observations to
//!   true, never mutates desired state, and never persists any
//!   state change on failure.
//!
//! **Campaign invariant.** Desired is authoritative configuration.
//! Provisioned and Running are observations. `machine.json`
//! records only desired state; everything else is computed from
//! reality by the reconciler at the moment of observation.
//!
//! Scope rule: no new runtime capability lives here. If this
//! file reaches for a Firecracker API, a mount namespace, a
//! vsock socket, or a policy engine, that is a scope violation
//! and the fix belongs on the substrate side. See
//! docs/research/campaign-ii-product-spine.md.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wasmos_authority_model::{
    Attestation, AuthorityClassification, AuthorityContribution, AuthoritySnapshot,
    FilesystemGrant, IdentityState, Layer, Persistence, PolicyState, PolicyStatus, Principal,
};

const HELP: &str = "\
wasmmachine — a machine you give an agent instead of your computer

USAGE:
    wasmmachine create <name> [--with <capability>]... [--startup <capability>]...
    wasmmachine start <name> [--json]

ARGS:
    <name>        short, stable machine name. Lowercase letters,
                  digits, '-' and '_'; up to 32 chars; cannot
                  start with '-' or '_'.
    <capability>  capability key. Same rules as <name>.

OPTIONS (create):
    --with <capability>     declare that the machine should have
                            this capability. Repeatable.
    --startup <capability>  declare that this capability should be
                            launched when the machine starts.
                            Capability must also appear in --with.
                            Repeatable.

OPTIONS (start):
    --json                  emit the reconciliation result as JSON
                            (pipes into wasmmachine-inspect's
                            vocabulary where overlapping).

OPTIONS (global):
    -h, --help              show this help
    -V, --version           show version

NOTES:
    Campaign II milestone 1. Lifecycle today is `create` + `start`.
    `connect`, `stop`, `resume`, `destroy`, `list` are the next
    breaks. `create` is declarative — it records desired state
    and does NOT install software. `start` is the reconciliation
    point; in M1 slice 2 it performs observe→diff→realize→observe
    and reports READY only from observed reality. See
    docs/research/campaign-ii-product-spine.md.
";

const SCHEMA_VERSION: &str = "wasmmachine.machine.v2";

// -----------------------------------------------------------------
// Record types — the authoritative, persisted shape.
// -----------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct MachineRecord {
    schema: String,
    name: String,
    machine_id: String,
    state: String,
    created_at_unix: u64,
    spec: MachineSpec,
    authority: AuthoritySnapshot,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct MachineSpec {
    #[serde(default)]
    capabilities: BTreeMap<String, CapabilityDecl>,
    #[serde(default)]
    startup: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct CapabilityDecl {
    desired: String,
}

// -----------------------------------------------------------------
// Reconciliation types — ephemeral, never persisted as spec.
// -----------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "snake_case")]
enum Observed {
    Absent,
    Present { note: String },
    Unknown { reason: String },
}

impl Observed {
    fn is_present(&self) -> bool {
        matches!(self, Observed::Present { .. })
    }
}

#[derive(Serialize, Clone)]
struct CapabilityObservation {
    desired: String,
    provisioned: Observed,
    running: Observed,
    in_startup: bool,
}

#[derive(Serialize, Clone)]
struct MachineObservation {
    machine_realization: Observed,
    persistent_storage: Observed,
    effective_authority: Observed,
    capabilities: BTreeMap<String, CapabilityObservation>,
    connection_endpoints: Observed,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "kebab-case")]
enum Need {
    Compute,
    PersistentFilesystem,
    EffectiveAuthority,
    Capability(String),
    StartupCapability(String),
    ConnectionEndpoint,
}

impl Need {
    fn label(&self) -> String {
        match self {
            Need::Compute => "compute".into(),
            Need::PersistentFilesystem => "persistent-filesystem".into(),
            Need::EffectiveAuthority => "effective-authority".into(),
            Need::Capability(n) => format!("capability:{n}"),
            Need::StartupCapability(n) => format!("startup-capability:{n}"),
            Need::ConnectionEndpoint => "connection-endpoint".into(),
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
enum ActionOutcome {
    // `Realized` and `AttemptFailed` are kept for future providers; the
    // reconciler only emits `NoProvider` in M1 slice 2 (no in-tree
    // substrate provider exists for any of the capability-shaped needs
    // of a durable machine). Removing the variants now would require
    // adding them back in slice 3; the dead-code allowance is cheaper.
    Realized {
        by: String,
        note: String,
    },
    NoProvider {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_gap: Option<String>,
    },
    AttemptFailed {
        by: String,
        reason: String,
    },
}

#[derive(Serialize, Clone)]
struct ReconcileAction {
    need: Need,
    outcome: ActionOutcome,
}

#[derive(Serialize, Clone)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Readiness {
    Ready,
    NotReady { unresolved: Vec<String> },
}

#[derive(Serialize)]
struct ReconcileResult {
    machine_name: String,
    machine_id: String,
    desired: MachineSpec,
    observed_before: MachineObservation,
    actions: Vec<ReconcileAction>,
    observed_after: MachineObservation,
    readiness: Readiness,
}

// -----------------------------------------------------------------
// Entry.
// -----------------------------------------------------------------

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let mut it = args.iter().skip(1).map(String::as_str);
    let sub = match it.next() {
        Some("-h") | Some("--help") => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("-V") | Some("--version") => {
            println!("wasmmachine {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(s) => s,
        None => {
            eprintln!("wasmmachine: missing subcommand\n");
            eprint!("{HELP}");
            return ExitCode::from(2);
        }
    };

    match sub {
        "create" => match parse_create(it) {
            Ok(a) => match create(a) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("wasmmachine: {e}");
                    ExitCode::from(1)
                }
            },
            Err(e) => {
                eprintln!("wasmmachine: {e}\n");
                eprint!("{HELP}");
                ExitCode::from(2)
            }
        },
        "start" => match parse_start(it) {
            Ok(a) => match start(a) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("wasmmachine: {e}");
                    ExitCode::from(1)
                }
            },
            Err(e) => {
                eprintln!("wasmmachine: {e}\n");
                eprint!("{HELP}");
                ExitCode::from(2)
            }
        },
        "connect" | "disconnect" | "stop" | "resume" | "destroy" | "list" => {
            eprintln!("wasmmachine: '{sub}' is the next lifecycle step but is not");
            eprintln!("implemented yet. The shell today does `create` + `start`.");
            eprintln!("See docs/research/campaign-ii-product-spine.md.");
            ExitCode::from(2)
        }
        "run" => {
            eprintln!("wasmmachine: 'run' was removed when Milestone 1 pivoted.");
            eprintln!("The product primitive is a machine, not an invocation.");
            eprintln!();
            eprintln!("Try:");
            eprintln!("  wasmmachine create <name>");
            eprintln!("  wasmmachine start <name>");
            eprintln!();
            eprintln!("See docs/research/campaign-ii-product-spine.md.");
            ExitCode::from(2)
        }
        other => {
            eprintln!("wasmmachine: unknown subcommand '{other}'\n");
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

// -----------------------------------------------------------------
// `create` — declarative. Records desired state. Unchanged shape
// from slice 1.
// -----------------------------------------------------------------

struct CreateArgs {
    name: String,
    with: Vec<String>,
    startup: Vec<String>,
}

fn parse_create<'a>(mut it: impl Iterator<Item = &'a str>) -> Result<CreateArgs, String> {
    let first = it
        .next()
        .ok_or_else(|| "create: missing <name>".to_string())?;
    if first == "-h" || first == "--help" {
        print!("{HELP}");
        std::process::exit(0);
    }
    let name = first.to_string();
    let mut with: Vec<String> = Vec::new();
    let mut startup: Vec<String> = Vec::new();
    while let Some(a) = it.next() {
        match a {
            "--with" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--with needs a capability argument".to_string())?;
                validate_capability_name(v)?;
                if with.iter().any(|c| c == v) {
                    return Err(format!("--with {v}: already declared"));
                }
                with.push(v.to_string());
            }
            "--startup" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--startup needs a capability argument".to_string())?;
                validate_capability_name(v)?;
                if startup.iter().any(|c| c == v) {
                    return Err(format!("--startup {v}: already declared"));
                }
                startup.push(v.to_string());
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    validate_name(&name)?;
    for s in &startup {
        if !with.iter().any(|c| c == s) {
            return Err(format!(
                "--startup {s}: must also appear in --with (declare the\n\
                 capability as present before declaring it as startup)"
            ));
        }
    }
    Ok(CreateArgs { name, with, startup })
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("machine name must not be empty".into());
    }
    if name.len() > 32 {
        return Err("machine name must be at most 32 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(
            "machine name may only use lowercase letters, digits, '-' and '_'".into(),
        );
    }
    if name.starts_with('-') || name.starts_with('_') {
        return Err("machine name may not start with '-' or '_'".into());
    }
    Ok(())
}

fn validate_capability_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("capability name must not be empty".into());
    }
    if name.len() > 32 {
        return Err("capability name must be at most 32 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(format!(
            "capability name '{name}' may only use lowercase letters, digits, '-' and '_'"
        ));
    }
    if name.starts_with('-') || name.starts_with('_') {
        return Err(format!("capability name '{name}' may not start with '-' or '_'"));
    }
    Ok(())
}

fn create(args: CreateArgs) -> Result<ExitCode, String> {
    let state_root = state_root()?;
    let machines_dir = state_root.join("machines");
    fs::create_dir_all(&machines_dir)
        .map_err(|e| format!("prepare {}: {e}", machines_dir.display()))?;

    let machine_dir = machines_dir.join(&args.name);
    if machine_dir.exists() {
        return Err(format!(
            "machine '{}' already exists at {}.\n\
             (Milestone 1 does not implement `destroy` yet. Remove the\n\
             directory manually to retry, or create a different name.)",
            args.name,
            machine_dir.display()
        ));
    }
    fs::create_dir_all(&machine_dir)
        .map_err(|e| format!("create {}: {e}", machine_dir.display()))?;

    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let machine_id = format!("urn:wasmmachine:local:{}", args.name);
    let spec = build_spec(&args);
    let snap = compose_machine_authority(&args.name, &machine_id, created_at);
    let record = MachineRecord {
        schema: SCHEMA_VERSION.to_string(),
        name: args.name.clone(),
        machine_id: machine_id.clone(),
        state: "created".to_string(),
        created_at_unix: created_at,
        spec,
        authority: snap,
    };
    let json = serde_json::to_string_pretty(&record)
        .map_err(|e| format!("serialize record: {e}"))?;
    let record_path = machine_dir.join("machine.json");
    fs::write(&record_path, json.as_bytes())
        .map_err(|e| format!("write {}: {e}", record_path.display()))?;

    render_create_summary(&record, &machine_dir);
    Ok(ExitCode::SUCCESS)
}

fn build_spec(args: &CreateArgs) -> MachineSpec {
    let mut capabilities: BTreeMap<String, CapabilityDecl> = BTreeMap::new();
    for c in &args.with {
        capabilities.insert(c.clone(), CapabilityDecl { desired: "present".into() });
    }
    MachineSpec {
        capabilities,
        startup: args.startup.clone(),
    }
}

fn compose_machine_authority(
    name: &str,
    machine_id: &str,
    created_at_unix: u64,
) -> AuthoritySnapshot {
    let session_urn = format!("session:create-{created_at_unix}");
    let principal = Principal {
        urn: machine_id.to_string(),
        display: name.to_string(),
    };

    let wm = AuthorityContribution {
        filesystem: vec![
            FilesystemGrant {
                guest_path: "/root".to_string(),
                read: true,
                write: true,
                persistence: Persistence::MachinePersistent,
                backing_label: "machine-rootfs".to_string(),
                granted_by: vec![Layer::WasmMachine],
            },
            FilesystemGrant {
                guest_path: "/tmp".to_string(),
                read: true,
                write: true,
                persistence: Persistence::Ephemeral,
                backing_label: "ephemeral".to_string(),
                granted_by: vec![Layer::WasmMachine],
            },
        ],
        network: Some(Vec::new()),
        capabilities: Vec::new(),
        secrets: Vec::new(),
        compute: Vec::new(),
    };

    AuthoritySnapshot::compose(
        principal,
        "localhost".to_string(),
        IdentityState {
            machine_urn: machine_id.to_string(),
            agent_urn: String::new(),
            session_urn,
            attestations: vec![Attestation {
                kind: "machine-created".to_string(),
                subject: name.to_string(),
                ok: true,
            }],
            platform_identity_hint: None,
        },
        PolicyState {
            engine: "default".to_string(),
            status: PolicyStatus::PermissiveWarnOnly,
            rules_loaded: 0,
        },
        &[wm],
    )
}

// -----------------------------------------------------------------
// `start` — reconciliation. observe -> diff -> realize -> observe.
// -----------------------------------------------------------------

struct StartArgs {
    name: String,
    emit_json: bool,
}

fn parse_start<'a>(mut it: impl Iterator<Item = &'a str>) -> Result<StartArgs, String> {
    let first = it
        .next()
        .ok_or_else(|| "start: missing <name>".to_string())?;
    if first == "-h" || first == "--help" {
        print!("{HELP}");
        std::process::exit(0);
    }
    let name = first.to_string();
    let mut emit_json = false;
    for a in it {
        match a {
            "--json" => emit_json = true,
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    validate_name(&name)?;
    Ok(StartArgs { name, emit_json })
}

fn start(args: StartArgs) -> Result<ExitCode, String> {
    let state_root = state_root()?;
    let machine_dir = state_root.join("machines").join(&args.name);
    let record_path = machine_dir.join("machine.json");

    if !record_path.exists() {
        return Err(format!(
            "machine '{}' does not exist (no record at {}).\n\
             Create it first with: wasmmachine create {}",
            args.name,
            record_path.display(),
            args.name
        ));
    }

    let json = fs::read_to_string(&record_path)
        .map_err(|e| format!("read {}: {e}", record_path.display()))?;
    let record: MachineRecord = serde_json::from_str(&json).map_err(|e| {
        format!(
            "parse {}: {e}\n(record schema is {}; this shell may have been\n\
             built for a different schema. Remove the directory manually\n\
             to retry.)",
            record_path.display(),
            SCHEMA_VERSION
        )
    })?;

    if record.schema != SCHEMA_VERSION {
        return Err(format!(
            "machine '{}' has schema {}; this shell expects {}.\n\
             (Milestone 1 does not implement migration.)",
            args.name, record.schema, SCHEMA_VERSION
        ));
    }

    match record.state.as_str() {
        "created" | "stopped" | "failed" => {}
        other => {
            return Err(format!(
                "machine '{}' is in state '{}'; start accepts only\n\
                 'created', 'stopped', 'failed'",
                args.name, other
            ));
        }
    }

    // Reconcile: observe, diff, realize, observe. The reconciler is
    // read-only w.r.t. the authoritative record. Any realization it
    // succeeds at lands as filesystem state the SECOND observation
    // will see — that is where idempotence lives.
    let result = reconcile(&record, &machine_dir);
    let ready = matches!(result.readiness, Readiness::Ready);

    if args.emit_json {
        let out = serde_json::to_string_pretty(&result)
            .map_err(|e| format!("serialize reconcile result: {e}"))?;
        println!("{out}");
    } else {
        render_reconcile_result(&result);
    }

    if ready {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

// -----------------------------------------------------------------
// Reconciler.
// -----------------------------------------------------------------

fn reconcile(record: &MachineRecord, machine_dir: &Path) -> ReconcileResult {
    let observed_before = observe(&record.spec, machine_dir);
    let needs = compute_needs(&record.spec, &observed_before);
    let actions = attempt_realization(&needs);
    let observed_after = observe(&record.spec, machine_dir);
    let readiness = compute_readiness(&record.spec, &observed_after);

    ReconcileResult {
        machine_name: record.name.clone(),
        machine_id: record.machine_id.clone(),
        desired: record.spec.clone(),
        observed_before,
        actions,
        observed_after,
        readiness,
    }
}

/// Observe reality. Honest about what we can and cannot see today.
/// NEVER infers "desired X implies observed X". A record on disk
/// does not imply a running machine.
fn observe(spec: &MachineSpec, machine_dir: &Path) -> MachineObservation {
    // Machine realization: a durable running thing addressable by
    // machine_id. The substrate has no such primitive today, so no
    // probe can return Present. Honest answer: Absent.
    let machine_realization = Observed::Absent;

    // Persistent storage: look for the only shell-side evidence
    // reconciliation could ever leave — a materialized rootfs under
    // the machine's state directory. For slice 2 the reconciler
    // never creates one; this will always observe Absent. The probe
    // exists so a future provider that does realize storage would
    // be detected idempotently on the next start.
    let rootfs_path = machine_dir.join("rootfs");
    let persistent_storage = if rootfs_path.is_dir() {
        Observed::Present {
            note: format!("rootfs at {}", rootfs_path.display()),
        }
    } else {
        Observed::Absent
    };

    // Effective authority: cannot be observed without a running
    // instance to probe. We refuse to answer this from the record.
    let effective_authority = Observed::Unknown {
        reason: "no running instance to probe".into(),
    };

    // Per-capability observations: provisioned and running both
    // require a running instance to probe. Honest answer today:
    // Unknown. Absent would be a stronger claim than we can make.
    let mut capabilities: BTreeMap<String, CapabilityObservation> = BTreeMap::new();
    for (name, decl) in &spec.capabilities {
        let in_startup = spec.startup.iter().any(|s| s == name);
        capabilities.insert(
            name.clone(),
            CapabilityObservation {
                desired: decl.desired.clone(),
                provisioned: Observed::Unknown {
                    reason: "no running instance to probe".into(),
                },
                running: Observed::Unknown {
                    reason: "no running instance to probe".into(),
                },
                in_startup,
            },
        );
    }

    // Connection endpoints: nothing exists to attach to.
    let connection_endpoints = Observed::Absent;

    MachineObservation {
        machine_realization,
        persistent_storage,
        effective_authority,
        capabilities,
        connection_endpoints,
    }
}

/// Produce capability-shaped needs by diffing desired against
/// observed. These are REQUIREMENTS, not implementation
/// instructions. The realization layer decides mechanisms.
fn compute_needs(spec: &MachineSpec, obs: &MachineObservation) -> Vec<Need> {
    let mut needs: Vec<Need> = Vec::new();

    if !obs.machine_realization.is_present() {
        needs.push(Need::Compute);
    }
    if !obs.persistent_storage.is_present() {
        needs.push(Need::PersistentFilesystem);
    }
    if !obs.effective_authority.is_present() {
        needs.push(Need::EffectiveAuthority);
    }
    for name in spec.capabilities.keys() {
        let provisioned = obs
            .capabilities
            .get(name)
            .map(|c| c.provisioned.is_present())
            .unwrap_or(false);
        if !provisioned {
            needs.push(Need::Capability(name.clone()));
        }
    }
    for name in &spec.startup {
        let running = obs
            .capabilities
            .get(name)
            .map(|c| c.running.is_present())
            .unwrap_or(false);
        if !running {
            needs.push(Need::StartupCapability(name.clone()));
        }
    }
    if !obs.connection_endpoints.is_present() {
        needs.push(Need::ConnectionEndpoint);
    }
    needs
}

/// Attempt realization for each need. For slice 2 there is NO
/// in-tree substrate provider for any of the capability-shaped
/// needs of a durable machine. Each attempt returns NoProvider
/// with a cross-reference to the SUBSTRATE-GAP the campaign log
/// records. **No fake implementations.**
fn attempt_realization(needs: &[Need]) -> Vec<ReconcileAction> {
    needs
        .iter()
        .cloned()
        .map(|need| {
            let outcome = match &need {
                Need::Compute => ActionOutcome::NoProvider {
                    reason: "no durable-machine primitive in-tree. existing \
                             execution primitives are transactional, not durable."
                        .into(),
                    substrate_gap: Some("M1-12".into()),
                },
                Need::PersistentFilesystem => ActionOutcome::NoProvider {
                    reason: "no durable, re-attachable rootfs provider. existing \
                             storage is materialized-and-destroyed per execution."
                        .into(),
                    substrate_gap: Some("M1-13".into()),
                },
                Need::EffectiveAuthority => ActionOutcome::NoProvider {
                    reason: "no consumer that translates declared authority into \
                             enforced runtime constraints at a provider boundary."
                        .into(),
                    substrate_gap: Some("M1-01".into()),
                },
                Need::Capability(name) => ActionOutcome::NoProvider {
                    reason: format!(
                        "no capability-provisioning seam for '{name}'. \
                         software installation into a durable machine's \
                         persistent state has no path today."
                    ),
                    substrate_gap: Some("M1-14".into()),
                },
                Need::StartupCapability(name) => ActionOutcome::NoProvider {
                    reason: format!(
                        "'{name}' is not provisioned and no running instance \
                         exists to launch it in. blocked by prior requirements."
                    ),
                    substrate_gap: Some("M1-14".into()),
                },
                Need::ConnectionEndpoint => ActionOutcome::NoProvider {
                    reason: "no interaction-surface primitive, and no running \
                             instance to attach to. blocked by prior requirements."
                        .into(),
                    substrate_gap: None,
                },
            };
            ReconcileAction { need, outcome }
        })
        .collect()
}

/// READY only when every requirement necessary for the declared
/// startup state has been observed as present. Capabilities not
/// in the startup set must be observed as provisioned, but need
/// not be observed as running.
fn compute_readiness(spec: &MachineSpec, obs: &MachineObservation) -> Readiness {
    let mut unresolved: Vec<String> = Vec::new();
    if !obs.machine_realization.is_present() {
        unresolved.push("machine realization".into());
    }
    if !obs.persistent_storage.is_present() {
        unresolved.push("persistent storage".into());
    }
    if !obs.effective_authority.is_present() {
        unresolved.push("effective authority".into());
    }
    for name in spec.capabilities.keys() {
        let provisioned = obs
            .capabilities
            .get(name)
            .map(|c| c.provisioned.is_present())
            .unwrap_or(false);
        if !provisioned {
            unresolved.push(format!("capability '{name}' provisioning"));
        }
    }
    for name in &spec.startup {
        let running = obs
            .capabilities
            .get(name)
            .map(|c| c.running.is_present())
            .unwrap_or(false);
        if !running {
            unresolved.push(format!("startup capability '{name}' running"));
        }
    }
    if unresolved.is_empty() {
        Readiness::Ready
    } else {
        Readiness::NotReady { unresolved }
    }
}

// -----------------------------------------------------------------
// Rendering — capability-shaped. No mechanism names in normal output.
// -----------------------------------------------------------------

fn render_create_summary(record: &MachineRecord, dir: &Path) {
    println!("Created machine '{}'.", record.name);
    println!();
    println!("Record          {}", dir.join("machine.json").display());
    println!("Machine ID      {}", record.machine_id);
    println!("State           {}", record.state);
    println!(
        "Classification  {} (declared)",
        classification_label(record.authority.classification)
    );
    println!(
        "Policy          {} ({:?})",
        record.authority.policy.engine, record.authority.policy.status
    );
    println!();

    println!("Filesystem (declared)");
    for g in &record.authority.filesystem {
        println!(
            "  {} {:22} {}  {}",
            mark(g.read || g.write),
            g.guest_path,
            perm(g.read, g.write),
            persistence_label(g.persistence),
        );
    }
    println!();

    println!("Network (declared)");
    if record.authority.network.is_empty() {
        println!("  (deny-all — no outbound reach until grants are added)");
    } else {
        for g in &record.authority.network {
            println!("  ✓ {}", g.display);
        }
    }
    println!();

    println!("Capabilities");
    if record.spec.capabilities.is_empty() {
        println!("  (none declared)");
    } else {
        for (name, decl) in &record.spec.capabilities {
            let in_startup = record.spec.startup.iter().any(|s| s == name);
            println!("  {name}");
            println!("    Desired       {}", capitalize(&decl.desired));
            println!("    Provisioned   No");
            if in_startup {
                println!("    Startup       Enabled");
            }
            println!("    Running       No");
        }
    }
    println!();

    println!("Next step");
    println!("  wasmmachine start {}", record.name);
    println!(
        "    reconciles desired state against the running substrate.\n    \
         It will not pass acceptance in milestone 1 — see the campaign doc."
    );
}

fn render_reconcile_result(r: &ReconcileResult) {
    println!("Machine {} ({})", r.machine_name, r.machine_id);
    println!("Reconciling desired state.");
    println!();

    println!("Desired");
    if r.desired.capabilities.is_empty() {
        println!("  (no capabilities declared)");
    } else {
        for (name, decl) in &r.desired.capabilities {
            let in_startup = r.desired.startup.iter().any(|s| s == name);
            if in_startup {
                println!(
                    "  {name}  desired={}  startup=enabled",
                    capitalize(&decl.desired)
                );
            } else {
                println!("  {name}  desired={}", capitalize(&decl.desired));
            }
        }
    }
    println!();

    println!("Observations");
    render_observation(&r.observed_before, "  ");
    println!();

    println!("Realization attempts");
    if r.actions.is_empty() {
        println!("  (no needs to realize — already converged)");
    } else {
        for a in &r.actions {
            print!("  {:30}", a.need.label());
            match &a.outcome {
                ActionOutcome::Realized { by, note } => {
                    println!("Realized by {by} ({note})");
                }
                ActionOutcome::NoProvider {
                    reason,
                    substrate_gap,
                } => {
                    let gap = substrate_gap
                        .as_deref()
                        .map(|g| format!(" [{g}]"))
                        .unwrap_or_default();
                    println!("No provider available{gap}");
                    for line in reason.lines() {
                        println!("    {}", line.trim_start());
                    }
                }
                ActionOutcome::AttemptFailed { by, reason } => {
                    println!("Attempt by {by} failed: {reason}");
                }
            }
        }
    }
    println!();

    if observations_differ(&r.observed_before, &r.observed_after) {
        println!("Observations (after realization)");
        render_observation(&r.observed_after, "  ");
        println!();
    } else {
        println!("Observations (after realization)");
        println!("  (unchanged — no realization occurred)");
        println!();
    }

    match &r.readiness {
        Readiness::Ready => {
            println!("Result: READY");
            println!();
            println!("  Every requirement necessary for the declared startup state");
            println!("  has been observed. The machine is realized.");
        }
        Readiness::NotReady { unresolved } => {
            println!("Result: NOT READY");
            println!();
            println!("  Unresolved");
            for u in unresolved {
                println!("    {u}");
            }
            println!();
            println!("  The machine declares what it wants; no substrate provider");
            println!("  can realize those requirements today. See the campaign doc");
            println!("  for the current substrate gap catalog:");
            println!("    docs/research/campaign-ii-product-spine.md");
        }
    }
}

fn render_observation(obs: &MachineObservation, prefix: &str) {
    println!("{prefix}Machine realization   {}", observed_label(&obs.machine_realization));
    println!("{prefix}Persistent storage    {}", observed_label(&obs.persistent_storage));
    println!("{prefix}Effective authority   {}", observed_label(&obs.effective_authority));
    for (name, c) in &obs.capabilities {
        let startup = if c.in_startup { "  startup=enabled" } else { "" };
        println!(
            "{prefix}Capability {name}  provisioned={}  running={}{startup}",
            observed_label(&c.provisioned),
            observed_label(&c.running),
        );
    }
    println!("{prefix}Connection endpoints  {}", observed_label(&obs.connection_endpoints));
}

fn observed_label(o: &Observed) -> String {
    match o {
        Observed::Absent => "Absent".to_string(),
        Observed::Present { note } => format!("Present ({note})"),
        Observed::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

fn observations_differ(a: &MachineObservation, b: &MachineObservation) -> bool {
    observed_json(&a.machine_realization) != observed_json(&b.machine_realization)
        || observed_json(&a.persistent_storage) != observed_json(&b.persistent_storage)
        || observed_json(&a.effective_authority) != observed_json(&b.effective_authority)
        || observed_json(&a.connection_endpoints) != observed_json(&b.connection_endpoints)
        || cap_obs_different(&a.capabilities, &b.capabilities)
}

fn cap_obs_different(
    a: &BTreeMap<String, CapabilityObservation>,
    b: &BTreeMap<String, CapabilityObservation>,
) -> bool {
    if a.len() != b.len() {
        return true;
    }
    for (k, va) in a {
        match b.get(k) {
            None => return true,
            Some(vb) => {
                if observed_json(&va.provisioned) != observed_json(&vb.provisioned)
                    || observed_json(&va.running) != observed_json(&vb.running)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn observed_json(o: &Observed) -> String {
    serde_json::to_string(o).unwrap_or_default()
}

// -----------------------------------------------------------------
// Helpers.
// -----------------------------------------------------------------

fn state_root() -> Result<PathBuf, String> {
    if let Some(explicit) = env::var_os("WASMMACHINE_STATE_DIR") {
        if !explicit.is_empty() {
            return Ok(PathBuf::from(explicit));
        }
    }
    if let Some(xdg) = env::var_os("XDG_STATE_HOME") {
        if !xdg.is_empty() {
            return Ok(PathBuf::from(xdg).join("wasmmachine"));
        }
    }
    let home = env::var_os("HOME").ok_or_else(|| {
        "cannot determine machine state directory: $HOME is unset.\n\
         Set $WASMMACHINE_STATE_DIR or $HOME to continue."
            .to_string()
    })?;
    Ok(PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("wasmmachine"))
}

fn classification_label(c: AuthorityClassification) -> &'static str {
    match c {
        AuthorityClassification::Minimal => "MINIMAL",
        AuthorityClassification::Restricted => "RESTRICTED",
        AuthorityClassification::Elevated => "ELEVATED",
        AuthorityClassification::Unrestricted => "UNRESTRICTED",
        AuthorityClassification::Custom => "CUSTOM",
    }
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "✓"
    } else {
        "✗"
    }
}

fn perm(r: bool, w: bool) -> &'static str {
    match (r, w) {
        (true, true) => "Read + Write",
        (true, false) => "Read",
        (false, true) => "Write",
        (false, false) => "(none)",
    }
}

fn persistence_label(p: Persistence) -> &'static str {
    match p {
        Persistence::Ephemeral => "Ephemeral",
        Persistence::SessionPersistent => "Session",
        Persistence::MachinePersistent => "Machine-persistent",
        Persistence::GloballyPersistent => "Global",
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
    }
}
