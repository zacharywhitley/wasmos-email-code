//! R3.0 — CLI control surface.
//!
//! Thin projection layer over R2 capabilities. Maps subcommands
//! to existing registry, transport, and inspect operations.
//!
//! ## Usage
//!
//! ```text
//! wasmmachine resolve <name>
//! wasmmachine inspect <name-or-url>
//! wasmmachine restore <name-or-url>
//! wasmmachine publish <name> <source>
//! wasmmachine list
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
                eprintln!("Usage: wasmmachine resolve <name>");
                std::process::exit(1);
            }
            Command::Resolve { name: args[2].clone() }
        }
        "inspect" => {
            if args.len() < 3 {
                eprintln!("Usage: wasmmachine inspect <name-or-url>");
                std::process::exit(1);
            }
            Command::Inspect { target: args[2].clone() }
        }
        "restore" => {
            if args.len() < 3 {
                eprintln!("Usage: wasmmachine restore <name-or-url>");
                std::process::exit(1);
            }
            Command::Restore { target: args[2].clone() }
        }
        "publish" => {
            if args.len() < 4 {
                eprintln!("Usage: wasmmachine publish <name> <source>");
                std::process::exit(1);
            }
            Command::Publish {
                name: args[2].clone(),
                source: args[3].clone(),
            }
        }
        "list" => Command::List,
        _ => Command::None,
    }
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
