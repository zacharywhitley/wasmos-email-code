//! `wasmmachine inspect` — Agent Environment Inspector CLI (Slice 2).
//!
//! Reads an `AuthoritySnapshot` (JSON from `--from FILE` or stdin)
//! and renders one of the §20 views. The real "read from a live
//! wasmos via the inspect WIT world" integration is a later slice;
//! today the CLI consumes the serialized model so an operator can
//! snapshot a running machine, store the JSON, and inspect it
//! offline.
//!
//! Design principles (§2):
//!   - Hide the machinery; expose the capability.
//!   - Capability-oriented, not syscall-oriented.
//!   - Deterministic classification; no "security score".

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_authority_model::{
    AuthorityClassification, AuthoritySnapshot, CapabilityGrant, ComputeGrant,
    ComputeIsolation, ComputeKind, FilesystemGrant, NetworkGrant, Persistence,
    SecretGrant,
};

const HELP: &str = "\
wasmmachine-inspect — view an agent environment

USAGE:
    wasmmachine-inspect [--from FILE] [SUBCOMMAND]

SUBCOMMANDS:
    (default)   full summary — one view answering 'what can this
                agent see / do / reach?'
    files       filesystem grants
    network     network destinations
    tools       capabilities (tools)
    secrets     secret availability (never values)
    compute     execution grants
    identity    machine / agent / session identity
    policy      policy engine + status
    activity    (stub) capability-oriented event stream

OPTIONS:
    --from FILE    read AuthoritySnapshot JSON from FILE (default: stdin)
    -h, --help     show this help
    -V, --version  show version
";

#[derive(Debug)]
enum Subcommand {
    Full,
    Files,
    Network,
    Tools,
    Secrets,
    Compute,
    Identity,
    Policy,
    Activity,
}

#[derive(Debug)]
struct Args {
    from: Option<PathBuf>,
    sub: Subcommand,
}

fn parse_args() -> Result<Args, String> {
    let mut from: Option<PathBuf> = None;
    let mut sub: Subcommand = Subcommand::Full;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("wasmmachine-inspect {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--from" => {
                from = Some(PathBuf::from(it.next().ok_or("--from needs an argument")?));
            }
            "files" => sub = Subcommand::Files,
            "network" => sub = Subcommand::Network,
            "tools" => sub = Subcommand::Tools,
            "secrets" => sub = Subcommand::Secrets,
            "compute" => sub = Subcommand::Compute,
            "identity" => sub = Subcommand::Identity,
            "policy" => sub = Subcommand::Policy,
            "activity" => sub = Subcommand::Activity,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args { from, sub })
}

fn read_snapshot(from: Option<PathBuf>) -> Result<AuthoritySnapshot, String> {
    let bytes = match from {
        Some(p) => std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?,
        None => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("stdin: {e}"))?;
            buf
        }
    };
    serde_json::from_slice(&bytes).map_err(|e| format!("parse AuthoritySnapshot JSON: {e}"))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("wasmmachine-inspect: {e}");
            eprintln!();
            eprintln!("{HELP}");
            return ExitCode::from(2);
        }
    };

    let snap = match read_snapshot(args.from) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("wasmmachine-inspect: {e}");
            return ExitCode::from(2);
        }
    };

    let mut out = std::io::stdout().lock();
    let r = match args.sub {
        Subcommand::Full => render_full(&mut out, &snap),
        Subcommand::Files => render_files(&mut out, &snap.filesystem),
        Subcommand::Network => render_network(&mut out, &snap.network),
        Subcommand::Tools => render_tools(&mut out, &snap.capabilities),
        Subcommand::Secrets => render_secrets(&mut out, &snap.secrets),
        Subcommand::Compute => render_compute(&mut out, &snap.compute),
        Subcommand::Identity => render_identity(&mut out, &snap),
        Subcommand::Policy => render_policy(&mut out, &snap),
        Subcommand::Activity => render_activity_stub(&mut out),
    };
    if let Err(e) = r {
        eprintln!("wasmmachine-inspect: output: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------
// Views
// ---------------------------------------------------------------

fn render_full(w: &mut impl Write, snap: &AuthoritySnapshot) -> std::io::Result<()> {
    writeln!(w, "{}", snap.principal.display)?;
    writeln!(w, "  {}", snap.principal.urn)?;
    writeln!(w)?;
    writeln!(
        w,
        "  Authority: {}",
        classification_label(snap.classification)
    )?;
    writeln!(w, "  Platform:  {}", snap.platform_label)?;
    writeln!(w, "  Policy:    {} ({:?})", snap.policy.engine, snap.policy.status)?;
    writeln!(w)?;

    writeln!(w, "FILES")?;
    if snap.filesystem.is_empty() {
        writeln!(w, "  (none)")?;
    } else {
        for g in &snap.filesystem {
            writeln!(
                w,
                "  {} {}  {}  ({})",
                mark(g.read || g.write),
                g.guest_path,
                perm(g.read, g.write),
                persistence_label(g.persistence),
            )?;
        }
    }
    writeln!(w)?;

    writeln!(w, "NETWORK")?;
    if snap.network.is_empty() {
        writeln!(w, "  (deny all)")?;
    } else {
        for g in &snap.network {
            writeln!(w, "  ✓ {}", g.display)?;
        }
    }
    writeln!(w)?;

    writeln!(w, "TOOLS")?;
    if snap.capabilities.is_empty() {
        writeln!(w, "  (none)")?;
    } else {
        for g in &snap.capabilities {
            writeln!(w, "  ✓ {}", g.display)?;
        }
    }
    writeln!(w)?;

    writeln!(w, "SECRETS")?;
    if snap.secrets.is_empty() {
        writeln!(w, "  (none)")?;
    } else {
        for g in &snap.secrets {
            writeln!(w, "  ✓ {}  ({})", g.display, g.scope_hint)?;
        }
    }
    writeln!(w)?;

    writeln!(w, "COMPUTE")?;
    if snap.compute.is_empty() {
        writeln!(w, "  (none)")?;
    } else {
        for g in &snap.compute {
            writeln!(
                w,
                "  ✓ {}  ({})",
                g.display,
                isolation_label(g.isolation)
            )?;
        }
    }
    Ok(())
}

fn render_files(w: &mut impl Write, fs: &[FilesystemGrant]) -> std::io::Result<()> {
    writeln!(w, "PATH               MODE          PERSISTENCE          BACKING")?;
    for g in fs {
        writeln!(
            w,
            "{:18} {:12}  {:20} {}",
            g.guest_path,
            perm(g.read, g.write),
            persistence_label(g.persistence),
            g.backing_label,
        )?;
    }
    Ok(())
}

fn render_network(w: &mut impl Write, net: &[NetworkGrant]) -> std::io::Result<()> {
    writeln!(w, "DESTINATION          PORTS      GRANTED-BY")?;
    for g in net {
        let ports = if g.ports.is_empty() {
            "any".to_string()
        } else {
            g.ports
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        writeln!(
            w,
            "{:20} {:10} {}",
            g.display,
            ports,
            layer_list(&g.granted_by)
        )?;
    }
    Ok(())
}

fn render_tools(w: &mut impl Write, caps: &[CapabilityGrant]) -> std::io::Result<()> {
    writeln!(w, "NAME            PROVIDER                GRANTED-BY")?;
    for g in caps {
        writeln!(
            w,
            "{:15} {:23} {}",
            g.display,
            g.provider_label,
            layer_list(&g.granted_by)
        )?;
    }
    Ok(())
}

fn render_secrets(w: &mut impl Write, secrets: &[SecretGrant]) -> std::io::Result<()> {
    writeln!(w, "SECRET           SCOPE                   GRANTED-BY")?;
    for g in secrets {
        writeln!(
            w,
            "{:16} {:23} {}",
            g.display,
            g.scope_hint,
            layer_list(&g.granted_by)
        )?;
    }
    Ok(())
}

fn render_compute(w: &mut impl Write, compute: &[ComputeGrant]) -> std::io::Result<()> {
    writeln!(w, "COMPUTE          KIND         ISOLATION           GRANTED-BY")?;
    for g in compute {
        writeln!(
            w,
            "{:16} {:12} {:19} {}",
            g.display,
            compute_kind_label(g.kind),
            isolation_label(g.isolation),
            layer_list(&g.granted_by)
        )?;
    }
    Ok(())
}

fn render_identity(w: &mut impl Write, snap: &AuthoritySnapshot) -> std::io::Result<()> {
    writeln!(w, "IDENTITY")?;
    writeln!(w, "  machine : {}", snap.identity.machine_urn)?;
    writeln!(w, "  agent   : {}", snap.identity.agent_urn)?;
    writeln!(w, "  session : {}", snap.identity.session_urn)?;
    if let Some(hint) = &snap.identity.platform_identity_hint {
        writeln!(w, "  platform-hint : {} (diagnostic only)", hint)?;
    }
    writeln!(w)?;
    writeln!(w, "ATTESTATIONS")?;
    for a in &snap.identity.attestations {
        writeln!(
            w,
            "  {} {}: {}",
            mark(a.ok),
            a.kind,
            a.subject,
        )?;
    }
    Ok(())
}

fn render_policy(w: &mut impl Write, snap: &AuthoritySnapshot) -> std::io::Result<()> {
    writeln!(w, "POLICY")?;
    writeln!(w, "  engine : {}", snap.policy.engine)?;
    writeln!(w, "  status : {:?}", snap.policy.status)?;
    writeln!(w, "  rules  : {}", snap.policy.rules_loaded)?;
    Ok(())
}

fn render_activity_stub(w: &mut impl Write) -> std::io::Result<()> {
    writeln!(
        w,
        "activity: event-stream integration lands in Inspector Slice 4; \
        the current snapshot does not carry historical events."
    )?;
    Ok(())
}

// ---------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------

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

fn perm(r: bool, w: bool) -> String {
    match (r, w) {
        (true, true) => "Read + Write".into(),
        (true, false) => "Read".into(),
        (false, true) => "Write".into(),
        (false, false) => "(none)".into(),
    }
}

fn persistence_label(p: Persistence) -> &'static str {
    match p {
        Persistence::Ephemeral => "Ephemeral",
        Persistence::SessionPersistent => "Session",
        Persistence::MachinePersistent => "Machine",
        Persistence::GloballyPersistent => "Global",
    }
}

fn compute_kind_label(k: ComputeKind) -> &'static str {
    match k {
        ComputeKind::Wasm => "Wasm",
        ComputeKind::NativeBuild => "NativeBuild",
        ComputeKind::HostShell => "HostShell",
        ComputeKind::Gpu => "GPU",
    }
}

fn isolation_label(i: ComputeIsolation) -> &'static str {
    match i {
        ComputeIsolation::SharedProcess => "SharedProcess",
        ComputeIsolation::EphemeralVm => "EphemeralVm",
        ComputeIsolation::DedicatedPool => "DedicatedPool",
        ComputeIsolation::HostAmbient => "HostAmbient!",
    }
}

fn layer_list(layers: &[wasmos_authority_model::Layer]) -> String {
    layers
        .iter()
        .map(|l| format!("{:?}", l))
        .collect::<Vec<_>>()
        .join("+")
}
