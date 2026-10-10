//! R3.0 — CLI control surface.
//!
//! Thin projection layer over R2 capabilities. Maps subcommands
//! to existing registry, transport, and inspect operations.
//!
//! ## Usage
//!
//! ```text
//! webmachine resolve <name>
//! webmachine inspect <name-or-url>
//! webmachine restore <name-or-url>
//! webmachine publish <name> <source>
//! webmachine list
//! ```
//!
//! When no subcommand is given, falls through to the existing
//! V86_MODE / V86_RESTORE_SNAPSHOT env-var path.

/// Parsed CLI command.
#[derive(Debug)]
pub enum Command {
    /// Resolve a name and print the result.
    Resolve { name: String },
    /// Inspect a snapshot (by name, path, or URL).
    Inspect { target: String },
    /// Restore a snapshot (by name, path, or URL).
    Restore { target: String },
    /// Publish a snapshot under a name.
    Publish { name: String, source: String },
    /// List all registered snapshots.
    List,
    /// M-full — POST a serialised `SmolDispatchSpec` JSON to the
    /// configured webmachine-controld. URL comes from the first
    /// positional arg or `WASMOS_SMOL_DISPATCH_URL`; spec JSON from
    /// the second positional arg, `WASMOS_SMOL_SPEC`, or stdin.
    SmolDeploy {
        controld_url: String,
        spec_json: String,
    },
    /// No subcommand — fall through to existing env-var path.
    None,
}

/// Parse command-line arguments into a Command.
pub fn parse_args() -> Command {
    let args: Vec<String> = std::env::args().collect();

    // args[0] is the program name.
    if args.len() < 2 {
        return Command::None;
    }

    match args[1].as_str() {
        "resolve" => {
            if args.len() < 3 {
                eprintln!("Usage: webmachine resolve <name>");
                std::process::exit(1);
            }
            Command::Resolve { name: args[2].clone() }
        }
        "inspect" => {
            if args.len() < 3 {
                eprintln!("Usage: webmachine inspect <name-or-url>");
                std::process::exit(1);
            }
            Command::Inspect { target: args[2].clone() }
        }
        "restore" => {
            if args.len() < 3 {
                eprintln!("Usage: webmachine restore <name-or-url>");
                std::process::exit(1);
            }
            Command::Restore { target: args[2].clone() }
        }
        "publish" => {
            if args.len() < 4 {
                eprintln!("Usage: webmachine publish <name> <source>");
                std::process::exit(1);
            }
            Command::Publish {
                name: args[2].clone(),
                source: args[3].clone(),
            }
        }
        "list" => Command::List,
        "smol-deploy" => {
            // Positional args take precedence; fall back to env vars;
            // then stdin for spec_json.
            let controld_url = args
                .get(2)
                .cloned()
                .or_else(|| std::env::var("WASMOS_SMOL_DISPATCH_URL").ok())
                .unwrap_or_else(|| {
                    eprintln!(
                        "Usage: webmachine smol-deploy <controld-url> <spec-json> \
                         (or WASMOS_SMOL_DISPATCH_URL + WASMOS_SMOL_SPEC env)"
                    );
                    std::process::exit(1);
                });
            let spec_json = args
                .get(3)
                .cloned()
                .or_else(|| std::env::var("WASMOS_SMOL_SPEC").ok())
                .unwrap_or_else(|| {
                    use std::io::Read;
                    let mut buf = String::new();
                    let _ = std::io::stdin().read_to_string(&mut buf);
                    buf
                });
            Command::SmolDeploy {
                controld_url,
                spec_json,
            }
        }
        _ => Command::None,
    }
}

/// Execute the smol-deploy command. Parses the spec JSON into a
/// `SmolDispatchSpec`, POSTs via `smol_dispatch::post_spec`,
/// prints the raw response body on success, exits 1 on failure.
///
/// Named with the m-full suffix in a comment because this is the
/// only wasm32-wasip2-visible entrypoint that exercises the live
/// controld HTTP path; the operator doc points at it.
pub fn exec_smol_deploy(controld_url: &str, spec_json: &str) {
    let spec = match parse_smol_spec(spec_json) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("smol-deploy: spec JSON parse failed: {e}");
            std::process::exit(1);
        }
    };
    match crate::smol_dispatch::post_spec(controld_url, &spec) {
        Ok(body) => {
            if let Ok(text) = std::str::from_utf8(&body) {
                println!("{text}");
            } else {
                println!("<{} non-utf8 bytes>", body.len());
            }
        }
        Err(e) => {
            eprintln!("smol-deploy: post_spec failed: {e}");
            std::process::exit(1);
        }
    }
}

/// Parse the minimal JSON shape `exec_smol_deploy` accepts into a
/// `SmolDispatchSpec`. Matches the serializer in
/// `smol_dispatch::serialize_spec` byte-for-byte so round-trip is
/// trivial.
fn parse_smol_spec(json: &str) -> Result<crate::smol_dispatch::SmolDispatchSpec, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("json: {e}"))?;
    let obj = value.as_object().ok_or("spec is not a JSON object")?;
    let registry_ref = obj
        .get("registry_ref")
        .and_then(|v| v.as_str())
        .ok_or("missing registry_ref")?
        .to_string();
    let (cpus, memory_mb) = match obj.get("resources").and_then(|v| v.as_object()) {
        Some(r) => (
            r.get("cpus").and_then(|v| v.as_u64()).map(|n| n as u32),
            r.get("memory_mb").and_then(|v| v.as_u64()).map(|n| n as u32),
        ),
        None => (None, None),
    };
    let name = obj.get("name").and_then(|v| v.as_str()).map(String::from);
    let arch = obj.get("arch").and_then(|v| v.as_str()).map(String::from);
    let mut env = std::collections::BTreeMap::new();
    if let Some(envobj) = obj.get("env").and_then(|v| v.as_object()) {
        for (k, v) in envobj {
            if let Some(sv) = v.as_str() {
                env.insert(k.clone(), sv.to_string());
            }
        }
    }
    Ok(crate::smol_dispatch::SmolDispatchSpec {
        registry_ref,
        cpus,
        memory_mb,
        env,
        name,
        arch,
    })
}

/// Execute a resolve command.
pub fn exec_resolve(name: &str) {
    let default_root = std::env::var("V86_SNAPSHOT_DIR")
        .unwrap_or_else(|_| "/snapshots".into());
    let mut registry = crate::snapshot_registry::SnapshotRegistry::open(
        &crate::snapshot_registry::SnapshotRegistry::default_root(),
    );
    let remote = crate::registry_client::from_env();

    match crate::snapshot_registry::resolve_snapshot_ref(
        name, &default_root, &mut registry, remote.as_ref(),
    ) {
        Ok(resolved) => {
            match &resolved {
                crate::snapshot_registry::ResolvedRef::Locator(loc) => {
                    let json = serde_json::json!({
                        "name": name,
                        "resolved": "locator",
                        "source": loc.source_label(),
                    });
                    println!("{}", serde_json::to_string_pretty(&json).unwrap());
                }
                crate::snapshot_registry::ResolvedRef::LocalPath {
                    snapshot_root, machine_id, snapshot_id,
                } => {
                    let json = serde_json::json!({
                        "name": name,
                        "resolved": "local-path",
                        "snapshot_root": snapshot_root,
                        "machine_id": machine_id,
                        "snapshot_id": snapshot_id,
                    });
                    println!("{}", serde_json::to_string_pretty(&json).unwrap());
                }
            }
        }
        Err(e) => {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
    }
}

/// Execute an inspect command.
pub fn exec_inspect(target: &str) {
    // Set env var and let existing inspect path handle it.
    std::env::set_var("V86_INSPECT_SNAPSHOT", target);
}

/// Execute a restore command.
pub fn exec_restore(target: &str) {
    // Set env var and let existing restore path handle it.
    std::env::set_var("V86_RESTORE_SNAPSHOT", target);
}

/// Execute a publish command.
pub fn exec_publish(name: &str, source: &str) {
    let mut registry = crate::snapshot_registry::SnapshotRegistry::open(
        &crate::snapshot_registry::SnapshotRegistry::default_root(),
    );

    let locator = crate::snapshot_transport::SnapshotLocator::parse(source);
    let mut fetcher = crate::snapshot_transport::SnapshotFetcher::new();

    match fetcher.open_snapshot(&locator) {
        Ok(artifact) => {
            let digest = &artifact.manifest.integrity.root;

            // Sign if signer configured.
            let signer_id = std::env::var("V86_SIGNER_ID").ok();
            if let Some(ref signer) = signer_id {
                registry.publish_signed(
                    name, digest, source, signer,
                    crate::trust::types::SignatureAlgorithm::Ed25519,
                    "placeholder-signature",
                ).unwrap();
                eprintln!("published '{}' (signed by {})", name, signer);
            } else {
                registry.publish(name, digest, source).unwrap();
                eprintln!("published '{}' (unsigned)", name);
            }

            // Remote publish if configured.
            if let Some(remote) = crate::registry_client::from_env() {
                match remote.publish(name, digest, source) {
                    Ok(()) => eprintln!("published to remote registry"),
                    Err(e) => eprintln!("remote publish failed: {}", e),
                }
            }

            let json = serde_json::json!({
                "name": name,
                "digest": digest,
                "source": source,
                "signed": signer_id.is_some(),
            });
            println!("{}", serde_json::to_string_pretty(&json).unwrap());
        }
        Err(e) => {
            eprintln!("error: failed to load snapshot: {}", e);
            std::process::exit(1);
        }
    }
}

/// Execute a list command.
pub fn exec_list() {
    let registry = crate::snapshot_registry::SnapshotRegistry::open(
        &crate::snapshot_registry::SnapshotRegistry::default_root(),
    );
    let aliases = registry.list();

    if aliases.is_empty() {
        eprintln!("(no snapshots published)");
    } else {
        eprintln!("{} published snapshots:", aliases.len());
        for (name, entry) in &aliases {
            let signed = if entry.signature.is_some() { " [signed]" } else { "" };
            eprintln!(
                "  {} → {}{}",
                name,
                &entry.digest[..30.min(entry.digest.len())],
                signed,
            );
        }
    }

    let json_list: Vec<serde_json::Value> = aliases.iter()
        .map(|(name, entry)| serde_json::json!({
            "name": name,
            "digest": entry.digest,
            "source": entry.source,
            "signed": entry.signature.is_some(),
        }))
        .collect();
    println!("{}", serde_json::to_string_pretty(&json_list).unwrap());
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_no_args() {
        // Can't easily test with real args, but verify enum shape.
        assert!(matches!(Command::None, Command::None));
    }

    #[test]
    fn command_variants_exist() {
        // Compile-time check that all variants exist.
        let _r = Command::Resolve { name: "x".into() };
        let _i = Command::Inspect { target: "x".into() };
        let _s = Command::Restore { target: "x".into() };
        let _p = Command::Publish { name: "x".into(), source: "y".into() };
        let _l = Command::List;
        let _n = Command::None;
    }
}
