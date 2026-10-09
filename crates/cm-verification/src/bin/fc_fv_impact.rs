//! FC-FV campaign change-impact resolver.
//!
//! Reads `verification/fortunecookie/change-impact.json` and prints
//! the set of TLA+ specs + Rust test crates affected by a given
//! set of changed crate names.
//!
//! Usage:
//!
//! ```text
//! fc-fv-impact --changed fc-authz-store,fc-authz-request
//! ```
//!
//! Prints, one per line:
//!
//! ```text
//! tla:FortuneCookieAuthzRequest
//! tla:FortuneCookieAuthzRequestConcurrency
//! tla:FortuneCookieDependencies
//! tla:FortuneCookieRetry
//! rust:cm-verification
//! rust:fortunecookie-formal-conformance
//! ```
//!
//! CI uses this to drive a selective verification run — see
//! `.github/workflows/component-verification.yml`.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Manifest {
    schema_version: u32,
    #[allow(dead_code)]
    description: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    changed_crate: String,
    tla_specs: Vec<String>,
    rust_tests: Vec<String>,
}

fn repo_root_from_argv0() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn parse_args() -> Option<BTreeSet<String>> {
    let mut args = std::env::args().skip(1);
    let mut changed = None;
    while let Some(a) = args.next() {
        if a == "--changed" {
            if let Some(v) = args.next() {
                changed = Some(
                    v.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
        } else if let Some(stripped) = a.strip_prefix("--changed=") {
            changed = Some(
                stripped
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            );
        }
    }
    changed
}

fn main() -> ExitCode {
    let changed = match parse_args() {
        Some(c) => c,
        None => {
            eprintln!("usage: fc-fv-impact --changed <crate1,crate2,...>");
            return ExitCode::from(2);
        }
    };

    let manifest_path = repo_root_from_argv0().join("verification/fortunecookie/change-impact.json");
    let text = match fs::read_to_string(&manifest_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot read {}: {e}", manifest_path.display());
            return ExitCode::from(2);
        }
    };
    let manifest: Manifest = match serde_json::from_str(&text) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("parse error: {e}");
            return ExitCode::from(2);
        }
    };
    if manifest.schema_version != 1 {
        eprintln!("unknown schema_version {}", manifest.schema_version);
        return ExitCode::from(2);
    }

    let mut specs = BTreeSet::new();
    let mut tests = BTreeSet::new();
    for entry in &manifest.entries {
        if changed.contains(&entry.changed_crate) {
            for s in &entry.tla_specs {
                specs.insert(s.clone());
            }
            for t in &entry.rust_tests {
                tests.insert(t.clone());
            }
        }
    }

    for s in &specs {
        println!("tla:{s}");
    }
    for t in &tests {
        println!("rust:{t}");
    }

    ExitCode::SUCCESS
}
