//! `wasmmachine` — Campaign II product shell (milestone 1).
//!
//! Two commands today: `wasmmachine create <name>` and
//! `wasmmachine start <name>`.
//!
//! - `create` is declarative. It records a machine's durable
//!   identity + desired state (capabilities, startup set) and
//!   its declared authority. It does NOT install software;
//!   that is a realization strategy decided at `start`.
//! - `start` is the reconciliation point between desired state
//!   and realized state. In milestone 1 the thinnest honest
//!   attempt walks the reconciliation sequence and surfaces
//!   every substrate break in capability-shaped terms.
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
    wasmmachine start <name>

ARGS:
    <name>        short, stable machine name. Lowercase letters,
                  digits, '-' and '_'; up to 32 chars; cannot
                  start with '-' or '_'.
    <capability>  capability key. Same rules as <name>. Known
                  examples: claude, ssh, git, cargo, python.

OPTIONS:
    --with <capability>     declare that the machine should have
                            this capability. Repeatable.
    --startup <capability>  declare that this capability should be
                            launched when the machine starts.
                            Capability must also appear in --with.
                            Repeatable.
    -h, --help              show this help
    -V, --version           show version

NOTES:
    Campaign II milestone 1. Lifecycle today is `create` + `start`.
    `connect`, `stop`, `resume`, `destroy`, `list` are the next
    breaks. `create` is declarative — it records desired state
    and does NOT install software. `start` is the reconciliation
    point; in M1 it walks the sequence and surfaces every
    substrate break. See docs/research/campaign-ii-product-spine.md.
";

const SCHEMA_VERSION: &str = "wasmmachine.machine.v2";

// -----------------------------------------------------------------
// Record types.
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

#[derive(Serialize, Deserialize, Default)]
struct MachineSpec {
    #[serde(default)]
    capabilities: BTreeMap<String, CapabilityDecl>,
    #[serde(default)]
    startup: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct CapabilityDecl {
    desired: String,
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
// `create` — declarative. Records desired state.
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

// -----------------------------------------------------------------
// Authority composition — machine-centered. Unchanged in shape from
// milestone 1, but subject now binds at `create` and refers to the
// durable machine identity rather than an invocation.
// -----------------------------------------------------------------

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
// `start` — reconciliation point. Reads the record, walks the
// start sequence, surfaces every substrate break honestly.
// -----------------------------------------------------------------

struct StartArgs {
    name: String,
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
    Ok(StartArgs { name })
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
            "parse {}: {e}\n\
             (record schema is {}; the shell may have been built for a different\n\
             schema. Remove the directory manually to retry.)",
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
        "starting" | "running" | "stopping" => {
            return Err(format!(
                "machine '{}' is in state '{}'; start accepts only\n\
                 'created', 'stopped', 'failed'",
                args.name, record.state
            ));
        }
        other => {
            return Err(format!(
                "machine '{}' has unknown state '{}'",
                args.name, other
            ));
        }
    }

    render_start_attempt(&record);

    // M1 thinnest: no step in the reconciliation sequence can
    // complete. The record's state is NOT updated — on-disk state
    // stays at 'created' so a user can `start` again without
    // tripping a stale-state check.
    Ok(ExitCode::from(1))
}

// -----------------------------------------------------------------
// Rendering.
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

    println!("What this shell does NOT yet do");
    println!("  start      implemented, but reconciliation fails against");
    println!("             the current substrate — try: wasmmachine start {}",
             record.name);
    println!("  connect    not implemented. Needs a running instance.");
    println!("  stop       not implemented.");
    println!("  resume     not implemented.");
    println!("  destroy    not implemented. Remove the record directory");
    println!("             manually ({}) to retry.", dir.display());
    println!("  list       not implemented. See `ls {}`.",
        dir.parent().map(|p| p.display().to_string())
            .unwrap_or_else(|| "<state>".to_string()));
}

fn render_start_attempt(record: &MachineRecord) {
    println!("Starting machine '{}' ({}).", record.name, record.machine_id);
    println!("Current state: {}", record.state);
    println!();
    println!("Reconciling desired state with the running substrate.");
    println!();

    println!("  materialize execution environment");
    println!("    gap: no durable-machine primitive in-tree.");
    println!("         WorkerLease is the closest existing shape (holds");
    println!("         a VM across a multi-execute window) but is TTL-");
    println!("         bounded and lease-id-keyed, not machine-id-keyed,");
    println!("         and is destroyed on release.");
    println!("         See SUBSTRATE-GAP M1-07 (persistence seam between");
    println!("         leases).");
    println!();

    println!("  attach persistent storage");
    println!("    gap: `rootfs_ref`-backed storage retention across runs");
    println!("         is unresolved. Firecracker provider materializes");
    println!("         rootfs from a template at acquire and destroys");
    println!("         it at release; overlayfs upperdir is deleted.");
    println!("         See SUBSTRATE-GAP M1-08 (rootfs namespace).");
    println!();

    println!("  reconcile desired capabilities");
    if record.spec.capabilities.is_empty() {
        println!("    (no capabilities declared)");
    } else {
        for (name, decl) in &record.spec.capabilities {
            println!(
                "    {:14} desired: {}   provisioned: no",
                name, decl.desired
            );
        }
        println!();
        println!("    gap: no capability-provisioning seam exists in-tree.");
        println!("         Software installation into a durable machine's");
        println!("         persistent storage requires one of:");
        println!("           (a) a running environment to install into");
        println!("               — chicken-and-egg;");
        println!("           (b) a shared package layer exposed by the");
        println!("               substrate — not present;");
        println!("           (c) component-level composition — only");
        println!("               applies to Wasm-component realizations.");
        println!("         None are wired for durable WasmMachines.");
        println!("         See SUBSTRATE-GAP M1-11 (capability provisioning).");
    }
    println!();

    println!("  establish effective authority");
    println!("    gap: no AuthoritySnapshot consumer enforces today.");
    println!("         Declared authority is captured in the record but");
    println!("         nothing translates it into effective runtime");
    println!("         constraints at provider boundaries.");
    println!("         See SUBSTRATE-GAP M1-01 (governed invocation).");
    println!();

    println!("  launch startup capabilities");
    if record.spec.startup.is_empty() {
        println!("    (none declared)");
    } else {
        for cap in &record.spec.startup {
            println!(
                "    {:14} startup: enabled   running: no",
                cap
            );
        }
        println!();
        println!("    gap: no running instance exists to launch into;");
        println!("         blocked by all prior steps.");
    }
    println!();

    println!("  expose connection endpoints");
    println!("    gap: no interaction surface. `connect` is unimplemented");
    println!("         and the substrate has no attach-to-running-machine");
    println!("         primitive. Blocked by the absence of a running");
    println!("         instance.");
    println!();

    println!("Result: start did not complete.");
    println!("Record state remains '{}' on disk.", record.state);
    println!();
    println!("The machine declares what it wants; the substrate cannot");
    println!("yet make that true. See docs/research/campaign-ii-product-spine.md.");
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
