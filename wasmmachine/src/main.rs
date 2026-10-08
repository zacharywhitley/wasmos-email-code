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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wasmos_authority_model::{
    Attestation, AuthorityClassification, AuthorityContribution, AuthoritySnapshot,
    FilesystemGrant, IdentityState, Layer, Persistence, PolicyState, PolicyStatus, Principal,
};
use wasmos_machine_daemon::{
    client::{self as daemon_client, DaemonClient},
    find_daemon_binary,
    wire::{
        CapabilityInstanceState as DaemonCapabilityState,
        MachineState as DaemonMachineState, RuntimeState as DaemonRuntimeState,
        TerminalRequest,
    },
};

mod provision;

use provision::{
    default_registry, pick_provisioner, CapabilityProvisioner, MachineContext,
    ProvisionObservation, ProvisionOutcome,
};

// `CapabilityProvisioner` is bound in a trait object (`&dyn ...`)
// below, so the import is actually used — the compiler's
// unused-import pass sometimes misses this. Reference it here
// explicitly so a careless cleanup pass does not remove it.
#[allow(dead_code)]
const _: fn(&dyn CapabilityProvisioner) -> &str = |p| p.name();

const HELP: &str = "\
wasmmachine — a machine you give an agent instead of your computer

USAGE:
    wasmmachine create <name> [--with <capability>]... [--startup <capability>]...
    wasmmachine start <name> [--json]
    wasmmachine connect <name>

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
    /// Machine-owned persistent state. Lives at
    /// `<state>/machines/<name>/durable/` on the host, mounted
    /// into the realization as a hard-wired WASI preopen at
    /// `/machine`. Named "machine-durable" (not "rootfs") because
    /// Slice 4 does not yet decide filesystem semantics inside
    /// the realization — only that machine state is distinct
    /// from any one realization's state.
    machine_durable_storage: Observed,
    effective_authority: Observed,
    capabilities: BTreeMap<String, CapabilityObservation>,
    connection_endpoints: Observed,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "kebab-case")]
enum Need {
    Compute,
    MachineDurableStorage,
    EffectiveAuthority,
    Capability(String),
    StartupCapability(String),
    ConnectionEndpoint,
}

impl Need {
    fn label(&self) -> String {
        match self {
            Need::Compute => "compute".into(),
            Need::MachineDurableStorage => "machine-durable-storage".into(),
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
    /// `scope` names what the current providers can honestly
    /// claim about the realization. Slice 3 introduces
    /// `"runtime-realization"` — the machine has a daemon-owned
    /// runtime whose lifetime is independent of the invoking
    /// CLI, but the full Campaign-II definition of READY
    /// (effective authority enforcement, durable filesystem,
    /// capability provisioning) is not yet solved. Later slices
    /// upgrade the scope.
    Ready { scope: String },
    NotReady {
        unresolved: Vec<String>,
    },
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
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
            Ok(a) => match start(a).await {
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
        "connect" => match parse_connect(it) {
            Ok(a) => match connect(a).await {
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
        "disconnect" | "stop" | "resume" | "destroy" | "list" => {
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

    // Slice 4: machine-durable storage is a directory owned by the
    // machine (NOT by any realization) at <machine_dir>/durable/.
    // Created empty here. The realization (slice-3 daemon) will mount
    // it into the guest as a WASI preopen at /machine. The directory
    // outlives any single realization — it is the sentinel's answer
    // to "where is my stuff?"
    //
    // Slice 9: durable/home/ is the machine user's $HOME. Created
    // here so startup capabilities and sessions both see a valid
    // HOME from the first realization onward. Applications write
    // their own config/credentials under this directory via the
    // ordinary dotfile convention; WasmMachine does not know
    // application layouts.
    let durable_dir = machine_dir.join("durable");
    fs::create_dir_all(&durable_dir)
        .map_err(|e| format!("create {}: {e}", durable_dir.display()))?;
    let home_dir = durable_dir.join("home");
    fs::create_dir_all(&home_dir)
        .map_err(|e| format!("create {}: {e}", home_dir.display()))?;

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

async fn start(args: StartArgs) -> Result<ExitCode, String> {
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

    // Ensure the control daemon is up. Asymmetric autostart —
    // only commands that require the control plane (like `start`)
    // ensure its existence. Pure-inspection commands do not.
    let daemon = ensure_daemon(&state_root).await?;

    // Reconcile: observe, diff, realize, observe. The reconciler is
    // read-only w.r.t. the authoritative record. Realization now
    // routes through the daemon; the daemon owns the live-realization
    // index. `machine.json` on disk remains the authoritative Desired.
    let result = reconcile(&record, &machine_dir, &daemon).await;
    let ready = matches!(result.readiness, Readiness::Ready { .. });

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
// `connect` — slice 7. Attach a human to a running realization.
//
// Connect does NOT reconcile. It is an operation against a
// reconciled machine, not another desired state. It does NOT
// mutate `machine.json`. It is ephemeral: client disconnect
// terminates the session; the machine continues running.
// -----------------------------------------------------------------

struct ConnectArgs {
    name: String,
}

fn parse_connect<'a>(mut it: impl Iterator<Item = &'a str>) -> Result<ConnectArgs, String> {
    let first = it
        .next()
        .ok_or_else(|| "connect: missing <name>".to_string())?;
    if first == "-h" || first == "--help" {
        print!("{HELP}");
        std::process::exit(0);
    }
    let name = first.to_string();
    for a in it {
        match a {
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    validate_name(&name)?;
    Ok(ConnectArgs { name })
}

async fn connect(args: ConnectArgs) -> Result<ExitCode, String> {
    let state_root = state_root()?;
    let machine_dir = state_root.join("machines").join(&args.name);
    let record_path = machine_dir.join("machine.json");

    if !record_path.exists() {
        return Err(format!(
            "machine '{}' does not exist (no record at {}).\n\
             Create and start it first:\n\
                 wasmmachine create {}\n\
                 wasmmachine start {}",
            args.name,
            record_path.display(),
            args.name,
            args.name,
        ));
    }
    let json = fs::read_to_string(&record_path)
        .map_err(|e| format!("read {}: {e}", record_path.display()))?;
    let record: MachineRecord = serde_json::from_str(&json)
        .map_err(|e| format!("parse {}: {e}", record_path.display()))?;

    // `connect` does NOT autostart the daemon or the realization.
    // Per the campaign note: "Commands requiring the control
    // plane may ensure it exists. Pure durable-state inspection
    // should not require it." Connect requires an already-running
    // realization — if the daemon is absent or has no realization
    // for this URN, that is an honest "machine is not running"
    // error, not an invitation to boot one up.
    let sock = daemon_client::sock_path(&state_root);
    if !sock.exists() {
        return Err(format!(
            "machine '{}' is not running (no daemon at {}).\n\
             Start it first:\n\
                 wasmmachine start {}",
            args.name,
            sock.display(),
            args.name,
        ));
    }
    let daemon = DaemonClient::new(sock);
    // Verify the daemon has a realization for this URN before
    // attaching.
    match daemon.observe(&record.machine_id).await {
        Ok(Some(ms)) if matches!(ms.state, DaemonRuntimeState::Running) => {}
        _ => {
            return Err(format!(
                "machine '{}' is not running — no live realization.\n\
                 Start it first:\n\
                     wasmmachine start {}",
                args.name, args.name,
            ));
        }
    }

    // Detect whether we're attached to a real terminal. If so,
    // we'll request a PTY session and put our own terminal into
    // raw mode. Otherwise, slice-7 piped byte path.
    let terminal = detect_terminal();
    let is_pty = terminal.is_some();

    let session = daemon
        .attach_session(&record.machine_id, &record.name, terminal)
        .await
        .map_err(|e| format!("attach session: {e}"))?;

    eprintln!(
        "wasmmachine: attached session {} to {} ({}).",
        session.session_id, record.name, record.machine_id
    );
    if !is_pty {
        eprintln!(
            "wasmmachine: non-interactive (no TTY on stdin+stdout). bash runs piped."
        );
    }

    // Raw mode + termios restoration via Drop guard. The guard
    // restores the host terminal on EVERY exit path from this
    // function — normal, Ctrl-C, panic, machine death. Treating
    // cleanup as a product requirement, per the slice-8 brief.
    let _restore_guard = if is_pty {
        Some(enter_raw_mode()?)
    } else {
        None
    };

    let io_path = std::path::PathBuf::from(&session.io_socket_path);
    let sock_stream = tokio::net::UnixStream::connect(&io_path)
        .await
        .map_err(|e| format!("connect to session UDS {}: {e}", io_path.display()))?;
    let (mut sock_read, mut sock_write) = sock_stream.into_split();

    // SIGWINCH forwarding — session control plane. On host
    // terminal resize, read new winsize and POST to the daemon's
    // resize endpoint. The daemon issues TIOCSWINSZ on the PTY
    // master; the TUI inside sees the resize.
    let resize_task = if is_pty {
        let daemon_sock = daemon_client::sock_path(&state_root);
        let urn = record.machine_id.clone();
        let sid = session.session_id.clone();
        Some(tokio::spawn(async move {
            let mut winch = match tokio::signal::unix::signal(
                tokio::signal::unix::SignalKind::window_change(),
            ) {
                Ok(s) => s,
                Err(_) => return,
            };
            loop {
                if winch.recv().await.is_none() {
                    break;
                }
                if let Some((cols, rows)) = current_window_size() {
                    let client = DaemonClient::new(daemon_sock.clone());
                    let _ = client.resize_session(&urn, &sid, cols, rows).await;
                }
            }
        }))
    } else {
        None
    };

    let a = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if sock_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sock_write.shutdown().await;
    });

    let b = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stdout = tokio::io::stdout();
        let mut buf = [0u8; 4096];
        loop {
            match sock_read.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if stdout.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    let _ = stdout.flush().await;
                }
                Err(_) => break,
            }
        }
    });

    let mut a = a;
    let mut b = b;
    if is_pty {
        // Interactive: exit on first finish. If bash exits
        // (task b finishes) we abort task a immediately —
        // otherwise it holds stdin open forever waiting for a
        // user who's no longer there. If the user disconnects
        // (task a finishes) we abort task b.
        tokio::select! {
            _ = &mut a => { b.abort(); },
            _ = &mut b => { a.abort(); },
        }
    } else {
        // Non-interactive: client stdin is a pipe. Task a
        // finishes on stdin EOF and shuts down the socket
        // write-half; daemon drains bash output, then its
        // bridge closes the socket read-half, and task b
        // finishes. Waiting for both is the only way
        // `printf 'echo hi\n' | wasmmachine connect` reliably
        // sees "hi" come back.
        let _ = tokio::join!(&mut a, &mut b);
    }
    if let Some(t) = resize_task {
        t.abort();
    }
    // Explicitly drop the raw-mode guard so termios is restored
    // BEFORE process::exit. `std::process::exit` does not run
    // Drop impls.
    drop(_restore_guard);
    eprintln!(
        "\r\nwasmmachine: session {} ended. Machine remains running.",
        session.session_id
    );
    // tokio::io::stdin() uses a blocking background thread that
    // doesn't get aborted when its JoinHandle is aborted — the
    // thread stays blocked on `read` until the fd closes. On a
    // PTY slave the fd is still held by the client's host
    // terminal, so the thread never returns and `main` never
    // reaches the OS exit. Call it ourselves.
    std::process::exit(0);
}

// -----------------------------------------------------------------
// Terminal handling (slice 8).
// -----------------------------------------------------------------

/// If both stdin and stdout are attached to a terminal, read its
/// dimensions and $TERM and return a `TerminalRequest`. Otherwise
/// `None` — the session will be a piped non-interactive byte path.
fn detect_terminal() -> Option<TerminalRequest> {
    use nix::sys::stat::fstat;
    use std::os::fd::AsRawFd;
    // stdin is fd 0, stdout is fd 1. isatty = fstat is a char device.
    // Simpler: use nix::unistd::isatty.
    use nix::unistd::isatty;
    let stdin_is_tty = isatty(std::io::stdin().as_raw_fd()).unwrap_or(false);
    let stdout_is_tty = isatty(std::io::stdout().as_raw_fd()).unwrap_or(false);
    if !(stdin_is_tty && stdout_is_tty) {
        return None;
    }
    let (cols, rows) = current_window_size().unwrap_or((80, 24));
    let term = env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());
    // Silence fstat warning — only kept because `nix` sometimes
    // moves the isatty impl.
    let _ = fstat;
    Some(TerminalRequest { cols, rows, term })
}

/// Read current host terminal window size by ioctl'ing stdout.
fn current_window_size() -> Option<(u16, u16)> {
    use nix::libc;
    use std::os::fd::AsRawFd;
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::ioctl(
            std::io::stdout().as_raw_fd(),
            libc::TIOCGWINSZ,
            &mut ws as *mut _,
        )
    };
    if rc != 0 {
        return None;
    }
    Some((ws.ws_col, ws.ws_row))
}

/// Put stdin into raw mode and return a guard that restores the
/// original termios on Drop. "Raw" here means `cfmakeraw` — the
/// minimum for a TUI to receive bytes directly without line
/// buffering, echo, or signal interpretation at the OS level.
fn enter_raw_mode() -> Result<RawModeGuard, String> {
    use nix::sys::termios::{self, SetArg};
    use std::os::fd::AsRawFd;
    let fd = std::io::stdin().as_raw_fd();
    let original = termios::tcgetattr(unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) })
        .map_err(|e| format!("tcgetattr(stdin): {e}"))?;
    let mut raw = original.clone();
    termios::cfmakeraw(&mut raw);
    termios::tcsetattr(
        unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) },
        SetArg::TCSANOW,
        &raw,
    )
    .map_err(|e| format!("tcsetattr(raw): {e}"))?;
    Ok(RawModeGuard { fd, original })
}

struct RawModeGuard {
    fd: std::os::fd::RawFd,
    original: nix::sys::termios::Termios,
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        use nix::sys::termios::{tcsetattr, SetArg};
        let _ = tcsetattr(
            unsafe { std::os::fd::BorrowedFd::borrow_raw(self.fd) },
            SetArg::TCSANOW,
            &self.original,
        );
    }
}

async fn ensure_daemon(state_root: &Path) -> Result<DaemonClient, String> {
    let bin = find_daemon_binary().map_err(|e| {
        format!(
            "{e}\n\
             (Expected a sibling-installed `wasmos-machine-daemon` next to\n\
             `wasmmachine`, or one on $PATH. Build it with:\n\
                 cargo build -p wasmos-machine-daemon)"
        )
    })?;
    daemon_client::ensure(state_root, &bin, Duration::from_secs(5))
        .await
        .map_err(|e| format!("could not ensure daemon: {e}"))
}

// -----------------------------------------------------------------
// Reconciler.
// -----------------------------------------------------------------

async fn reconcile(
    record: &MachineRecord,
    machine_dir: &Path,
    daemon: &DaemonClient,
) -> ReconcileResult {
    let durable_dir = machine_dir.join("durable");
    let provisioners = default_registry();
    let observed_before =
        observe(&record.spec, machine_dir, &record.machine_id, daemon, &provisioners).await;
    let needs = compute_needs(&record.spec, &observed_before);
    let actions = attempt_realization(
        &needs,
        &record.machine_id,
        &record.name,
        &durable_dir,
        daemon,
        &provisioners,
        &record.spec,
    )
    .await;
    let observed_after =
        observe(&record.spec, machine_dir, &record.machine_id, daemon, &provisioners).await;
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
async fn observe(
    spec: &MachineSpec,
    machine_dir: &Path,
    machine_id: &str,
    daemon: &DaemonClient,
    provisioners: &[Box<dyn CapabilityProvisioner>],
) -> MachineObservation {
    // Machine realization: ask the daemon. The daemon probes
    // provider-side liveness (e.g. kill(pid, 0), Firecracker API)
    // before answering — this is the M1-15 observation primitive.
    let (machine_realization, daemon_state) =
        match daemon.observe(machine_id).await {
            Ok(Some(ms)) => match ms.state {
                DaemonRuntimeState::Running => (
                    Observed::Present {
                        note: format!(
                            "{} instance {} (pid={})",
                            ms.provider,
                            ms.instance_id,
                            ms.pid.unwrap_or(0),
                        ),
                    },
                    Some(ms),
                ),
                DaemonRuntimeState::Dead => (Observed::Absent, Some(ms)),
                DaemonRuntimeState::Absent => (Observed::Absent, None),
            },
            Ok(None) => (Observed::Absent, None),
            Err(e) => (
                Observed::Unknown {
                    reason: format!("daemon not reachable: {e}"),
                },
                None,
            ),
        };

    // Machine-durable storage. Slice 4 realizes this as a
    // host directory at <machine_dir>/durable/, mounted into the
    // realization as a WASI preopen at /machine. The observation
    // is Present when BOTH the directory exists on disk AND the
    // daemon reports it is attached to the current realization —
    // either half alone is a weaker claim than the product makes.
    let durable_dir = machine_dir.join("durable");
    let durable_on_disk = durable_dir.is_dir();
    let durable_attached = daemon_state
        .as_ref()
        .and_then(|ms| ms.machine_durable_dir.as_deref())
        .map(|p| std::path::Path::new(p) == durable_dir.as_path())
        .unwrap_or(false);
    let machine_durable_storage = match (durable_on_disk, durable_attached) {
        (true, true) => Observed::Present {
            note: format!(
                "attached at host {} -> guest /machine",
                durable_dir.display()
            ),
        },
        (true, false) => Observed::Present {
            note: format!(
                "exists on host at {} but no realization has attached it yet",
                durable_dir.display()
            ),
        },
        (false, _) => Observed::Absent,
    };

    // Effective authority. Slice 4 wires exactly ONE grant from
    // the declared authority (the machine-durable preopen); the
    // rest of the AuthoritySnapshot is not yet translated into
    // runtime constraints. M1-01 is PARTIAL, not resolved.
    let effective_authority = match &daemon_state {
        Some(ms) if matches!(ms.state, DaemonRuntimeState::Running) => Observed::Present {
            note: "one grant translated (machine-durable); general translator \
                   open (M1-01 PARTIAL)"
                .to_string(),
        },
        _ => Observed::Unknown {
            reason: "no running instance to probe".into(),
        },
    };

    // Per-capability observations.
    //
    // Provisioned (slice 5): consult the matching provisioner,
    // which reads only machine-durable state. This answer does
    // NOT depend on whether the realization is currently
    // running, on the host's PATH, or on any daemon-side
    // bookkeeping. If no provisioner can handle this
    // capability, the honest answer is Unknown.
    //
    // Running (still slice-6 territory): no capability-level
    // launcher exists yet, so no probe can return Present.
    // Honest answer: Unknown.
    let durable_dir_for_obs = machine_dir.join("durable");
    let mut capabilities: BTreeMap<String, CapabilityObservation> = BTreeMap::new();
    for (name, decl_record) in &spec.capabilities {
        let in_startup = spec.startup.iter().any(|s| s == name);
        let machine_name = machine_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let ctx = MachineContext {
            machine_id,
            machine_name,
            durable_dir: &durable_dir_for_obs,
        };
        let provisioned = match pick_provisioner(provisioners, name) {
            Some(p) => {
                let obs: ProvisionObservation = p.observe(&ctx, name, decl_record);
                if obs.provisioned {
                    Observed::Present {
                        note: obs
                            .evidence
                            .unwrap_or_else(|| format!("provisioned by {}", p.name())),
                    }
                } else {
                    Observed::Absent
                }
            }
            None => Observed::Unknown {
                reason: format!(
                    "no provisioner can realize capability '{name}' (M1-14)"
                ),
            },
        };
        // Slice 6: Running comes from the daemon's capability
        // observer, which probes the capability's child liveness.
        // Independent of provisioned state and of the host.
        let running = match daemon.observe_capability(machine_id, name).await {
            Ok(Some(cs)) => match cs.state {
                DaemonRuntimeState::Running => Observed::Present {
                    note: format!(
                        "{} instance {} (pid={})",
                        cs.provider,
                        cs.instance_id,
                        cs.pid.unwrap_or(0),
                    ),
                },
                DaemonRuntimeState::Dead => Observed::Absent,
                DaemonRuntimeState::Absent => Observed::Absent,
            },
            Ok(None) => Observed::Absent,
            Err(e) => Observed::Unknown {
                reason: format!("daemon not reachable: {e}"),
            },
        };
        capabilities.insert(
            name.clone(),
            CapabilityObservation {
                desired: decl_record.desired.clone(),
                provisioned,
                running,
                in_startup,
            },
        );
    }

    // Connection endpoints: nothing exists to attach to.
    let connection_endpoints = Observed::Absent;

    MachineObservation {
        machine_realization,
        machine_durable_storage,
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
    if !obs.machine_durable_storage.is_present() {
        needs.push(Need::MachineDurableStorage);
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

/// Attempt realization for each need. Compute → daemon;
/// MachineDurableStorage → shell mkdir; Capability → first matching
/// provisioner from the registry.
async fn attempt_realization(
    needs: &[Need],
    machine_id: &str,
    machine_name: &str,
    durable_dir: &Path,
    daemon: &DaemonClient,
    provisioners: &[Box<dyn CapabilityProvisioner>],
    spec: &MachineSpec,
) -> Vec<ReconcileAction> {
    let mut actions = Vec::with_capacity(needs.len());
    for need in needs.iter().cloned() {
        let outcome = match &need {
            Need::Compute => match daemon.realize(machine_id, Some(durable_dir)).await {
                Ok(ms) => action_outcome_from_daemon(ms),
                Err(e) => ActionOutcome::AttemptFailed {
                    by: "wasmos-machine-daemon".into(),
                    reason: format!("realize: {e}"),
                },
            },
            Need::MachineDurableStorage => {
                // Idempotent mkdir. The directory was created at
                // `create` time; this exists so a user who manually
                // removes it can repair by re-running `start`.
                match fs::create_dir_all(durable_dir) {
                    Ok(()) => ActionOutcome::Realized {
                        by: "wasmmachine (shell-side)".into(),
                        note: format!("mkdir -p {}", durable_dir.display()),
                    },
                    Err(e) => ActionOutcome::AttemptFailed {
                        by: "wasmmachine (shell-side)".into(),
                        reason: format!("mkdir {}: {e}", durable_dir.display()),
                    },
                }
            }
            Need::EffectiveAuthority => ActionOutcome::NoProvider {
                reason: "no general translator from declared authority to \
                         enforced runtime constraints. slice 4 wires exactly \
                         one hard-wired preopen (machine-durable at /machine) \
                         — M1-01 PARTIAL. the full translator is a later slice."
                    .into(),
                substrate_gap: Some("M1-01".into()),
            },
            Need::Capability(name) => {
                let ctx = MachineContext {
                    machine_id,
                    machine_name,
                    durable_dir,
                };
                let decl = spec.capabilities.get(name).cloned().unwrap_or(CapabilityDecl {
                    desired: "present".into(),
                });
                match pick_provisioner(provisioners, name) {
                    Some(p) => match p.provision(&ctx, name, &decl) {
                        Ok(ProvisionOutcome::Installed { by, note }) => {
                            ActionOutcome::Realized { by, note }
                        }
                        Ok(ProvisionOutcome::AlreadyPresent { by }) => {
                            ActionOutcome::Realized {
                                by,
                                note: "already present in durable state".into(),
                            }
                        }
                        Err(e) => ActionOutcome::AttemptFailed {
                            by: p.name().to_string(),
                            reason: e.to_string(),
                        },
                    },
                    None => ActionOutcome::NoProvider {
                        reason: format!(
                            "no provisioner can realize capability '{name}'. slice 5 \
                             ships only `claude-host-copy`; other capabilities are \
                             later-slice work."
                        ),
                        substrate_gap: Some("M1-14".into()),
                    },
                }
            }
            Need::StartupCapability(name) => {
                // Resolve the machine-owned artifact via the same
                // provisioner that owns observe(). The daemon
                // never discovers artifacts on its own — the
                // artifact is already in machine-durable state
                // (slice 5); the shell tells the daemon where.
                let ctx = MachineContext {
                    machine_id,
                    machine_name,
                    durable_dir,
                };
                let decl = spec.capabilities.get(name).cloned().unwrap_or(CapabilityDecl {
                    desired: "present".into(),
                });
                let p = pick_provisioner(provisioners, name);
                let artifact = p
                    .and_then(|p| p.observe(&ctx, name, &decl).evidence)
                    // Evidence is e.g. "artifact at <path>". Strip
                    // the prefix to recover a path.
                    .map(|s| {
                        s.strip_prefix("artifact at ")
                            .map(|t| t.to_string())
                            .unwrap_or(s)
                    });
                match artifact {
                    Some(path) => match daemon
                        .start_capability(machine_id, name, std::path::Path::new(&path))
                        .await
                    {
                        Ok(cs) => match cs.state {
                            DaemonRuntimeState::Running => ActionOutcome::Realized {
                                by: format!(
                                    "wasmos-machine-daemon ({})",
                                    cs.provider
                                ),
                                note: format!(
                                    "capability instance {} (pid={})",
                                    cs.instance_id,
                                    cs.pid.unwrap_or(0)
                                ),
                            },
                            other => ActionOutcome::AttemptFailed {
                                by: format!(
                                    "wasmos-machine-daemon ({})",
                                    cs.provider
                                ),
                                reason: format!(
                                    "launched but immediately observed {other:?}"
                                ),
                            },
                        },
                        Err(e) => ActionOutcome::AttemptFailed {
                            by: "wasmos-machine-daemon".into(),
                            reason: format!("start capability '{name}': {e}"),
                        },
                    },
                    None => ActionOutcome::NoProvider {
                        reason: format!(
                            "no provisioned artifact for '{name}' — slice-5 \
                             provisioning did not complete, so slice-6 cannot \
                             launch it. blocked by prior requirements."
                        ),
                        substrate_gap: None,
                    },
                }
            }
            Need::ConnectionEndpoint => ActionOutcome::NoProvider {
                reason: "no interaction-surface primitive — `connect` lands \
                         in a later slice."
                    .into(),
                substrate_gap: None,
            },
        };
        actions.push(ReconcileAction { need, outcome });
    }
    actions
}

fn action_outcome_from_daemon(ms: DaemonMachineState) -> ActionOutcome {
    match ms.state {
        DaemonRuntimeState::Running => ActionOutcome::Realized {
            by: format!("wasmos-machine-daemon ({})", ms.provider),
            note: format!(
                "instance {} (pid={})",
                ms.instance_id,
                ms.pid.unwrap_or(0),
            ),
        },
        DaemonRuntimeState::Dead => ActionOutcome::AttemptFailed {
            by: format!("wasmos-machine-daemon ({})", ms.provider),
            reason: "realized but immediately observed dead".into(),
        },
        DaemonRuntimeState::Absent => ActionOutcome::AttemptFailed {
            by: "wasmos-machine-daemon".into(),
            reason: "realize returned absent — provider rejected the request".into(),
        },
    }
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
    if !obs.machine_durable_storage.is_present() {
        unresolved.push("machine-durable storage".into());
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
            unresolved.push(format!(
                "startup capability '{name}' running (no capability-level \
                 launcher — M1-23 open)"
            ));
        }
    }
    if unresolved.is_empty() {
        // Scope ladder:
        //   slice 3  →  "runtime-realization"
        //   slice 4  →  "machine-durable"
        //   slice 5  →  "capability-provisioned"
        //   slice 6  →  "startup-realized"
        //
        // Each is strictly stronger than the previous. Scope
        // selection: a bare machine stays at "machine-durable";
        // a machine with capabilities but no startup declared
        // reaches "capability-provisioned"; a machine whose every
        // declared startup capability is observed Running reaches
        // "startup-realized". Full Campaign-II READY remains
        // higher (connect/interaction belongs to slice 7+).
        let scope = if spec.capabilities.is_empty() {
            "machine-durable"
        } else if spec.startup.is_empty() {
            "capability-provisioned"
        } else {
            "startup-realized"
        }
        .to_string();
        Readiness::Ready { scope }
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
    println!(
        "Machine user    {}  (durable; $HOME at {})",
        wasmos_machine_daemon::runtime::machine_user::MACHINE_USER,
        dir.join("durable").join("home").display()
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
        Readiness::Ready { scope } => {
            println!("Result: READY ({scope})");
            println!();
            match scope.as_str() {
                "startup-realized" => {
                    println!("  Every declared startup capability is independently");
                    println!("  observed as Running, launched from a machine-owned");
                    println!("  artifact. Capability instances are owned by the");
                    println!("  machine realization; destroying the realization");
                    println!("  destroys them; destroying a capability leaves the");
                    println!("  realization intact.");
                    println!();
                    println!("  Scope limits (NOT yet solved in slice 6):");
                    println!("    M1-25 — no attachable interaction surface. The");
                    println!("            capability runs; the human cannot yet");
                    println!("            connect to it. Slice 7.");
                    println!("    M1-01 — only the machine-durable grant is in the");
                    println!("            translator; general authority is open.");
                    println!("  The full Campaign-II READY lands when these resolve.");
                }
                "capability-provisioned" => {
                    println!("  Every declared capability is reconciled into");
                    println!("  machine-owned durable state and independently");
                    println!("  observed as provisioned. Capability artifacts");
                    println!("  survive runtime instance replacement.");
                    println!();
                    println!("  Scope limits (NOT yet solved in slice 5):");
                    println!("    M1-23 — no capability-level launcher. Declared");
                    println!("            startup capabilities remain NOT RUNNING.");
                    println!("    M1-01 — only the machine-durable grant is in the");
                    println!("            translator; general authority is open.");
                    println!("  The full Campaign-II READY lands when these resolve.");
                }
                "machine-durable" => {
                    println!("  A daemon-owned realization exists AND is attached");
                    println!("  to the machine's durable storage. State written by");
                    println!("  one realization survives into the next. No");
                    println!("  capabilities declared.");
                }
                "runtime-realization" => {
                    println!("  A daemon-owned realization exists. Its lifetime is");
                    println!("  independent of this CLI invocation; a fresh `start`");
                    println!("  will observe it rather than create a new one.");
                }
                other => {
                    println!("  Readiness scope: {other}");
                }
            }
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
    println!("{prefix}Machine realization      {}", observed_label(&obs.machine_realization));
    println!("{prefix}Machine-durable storage  {}", observed_label(&obs.machine_durable_storage));
    println!("{prefix}Effective authority      {}", observed_label(&obs.effective_authority));
    for (name, c) in &obs.capabilities {
        let startup = if c.in_startup { "  startup=enabled" } else { "" };
        println!(
            "{prefix}Capability {name}     provisioned={}  running={}{startup}",
            observed_label(&c.provisioned),
            observed_label(&c.running),
        );
    }
    println!("{prefix}Connection endpoints     {}", observed_label(&obs.connection_endpoints));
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
        || observed_json(&a.machine_durable_storage) != observed_json(&b.machine_durable_storage)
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
