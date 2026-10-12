//! Static check that no wasmos consumer takes the ADR-0029 §6.5
//! shortcut of "pull `wasmos-runtime-select` for its `SelectedRuntime`
//! aliases AND directly name `wasmos-runtime-wasmtime-*` on the side."
//!
//! The `compile_error!` in `wasmos-runtime-wasmtime-v48/src/lib.rs`
//! (behind the negated `wasmos-facade-authorized` feature) catches the
//! *pure* case: a crate that names the adapter and nothing else. But
//! Cargo's feature-unification means a crate that ALSO pulls
//! `wasmos-runtime-select` (which enables that feature in its passthrough)
//! makes the compile_error disarm silently. The dual-dep bypass is what
//! this test catches.
//!
//! The rule: a crate that names `wasmos-runtime-select` in ANY
//! `[dependencies]` / `[dev-dependencies]` / `[build-dependencies]`
//! block MUST NOT also name `wasmos-runtime-wasmtime-v48` or
//! `wasmos-runtime-wasmtime-edge` in the same manifest. The selector
//! IS the sanctioned way to reach the adapter — a direct dep alongside
//! is either accidental (leftover from a partial migration) or a
//! deliberate escape, and both should surface as review moments.
//!
//! Whitelist (crates the rule intentionally doesn't apply to):
//!   - `runtime/wasmtime/v48`     — the adapter defining itself
//!   - `runtime/wasmtime/edge`    —  ""
//!   - `runtime/selector`         — the selector aggregating them
//!   - the root workspace `Cargo.toml`'s `[workspace.dependencies]` —
//!     an aggregation, not a consumption
//!
//! Discovery model: scan every `Cargo.toml` under the wasmos repo root
//! that git tracks (so vendored / target / uncommitted paths are
//! skipped). Nested-workspace manifests are included — a nested-workspace
//! consumer bypasses the gate just as effectively as a top-level one.

use std::path::{Path, PathBuf};
use std::process::Command;

const SELECT_DEP: &str = "wasmos-runtime-select";
const V48_DEP: &str = "wasmos-runtime-wasmtime-v48";
const EDGE_DEP: &str = "wasmos-runtime-wasmtime-edge";

/// Crates the rule intentionally does not apply to, expressed as
/// paths relative to the wasmos repo root.
const WHITELIST: &[&str] = &[
    // The three adapter crates naming themselves. (v46 exists to
    // serve consumers pinned to wasmtime 46 — see
    // runtime/wasmtime/v46/Cargo.toml for the ADR-0029 §25
    // crate-name-immutability rationale.)
    "runtime/wasmtime/v48/Cargo.toml",
    "runtime/wasmtime/edge/Cargo.toml",
    "runtime/wasmtime/v46/Cargo.toml",
    // The selector aggregating them.
    "runtime/selector/Cargo.toml",
    // Root workspace Cargo.toml — `[workspace.dependencies]` is
    // aggregation, not consumption. A member crate that picks up an
    // adapter via `workspace = true` still counts because ITS
    // Cargo.toml names the dep.
    "Cargo.toml",
    // Differential-testing harnesses. They DELIBERATELY name both
    // adapters (v48 AND edge) to compare their outputs check-by-check
    // — the selector picks exactly one, so the sanctioned path can't
    // serve this use case. See each Cargo.toml's description for the
    // motivating rationale.
    "runtime/differential/Cargo.toml",
    "runtime/perf/Cargo.toml",
    "wasm-cm/tests/differential/Cargo.toml",
    // FortuneCookie's own wasmtime-v48 executor. The crate name pins
    // to the wasmtime major intentionally per FC's runtime-crate
    // convention (fc-runtime-wasmtime-{v46,v48,edge,...}) — layering
    // FC-specific ctx-marshalling on top of the wasmos adapter is the
    // crate's stated purpose. Not a §6.5 shortcut.
    "fortunecookie/runtime/crates/fc-runtime-wasmtime-v48/Cargo.toml",
    // tvm-wasm — deferred by the 2026-09-26 selector-migration arc
    // pending a wasmos release cut. `tvm-wasm/Cargo.toml`'s reference
    // is a `[patch]` redirect for the inner `tvm-wasmtime` crate's
    // git dep to a released tag; `tvm-wasm/crates/tvm-wasmtime`
    // itself pins to `tag = "v0.3.2"` which pre-dates
    // wasmos-runtime-select. Both entries retire when the git-tag
    // bumps. See docs/design/runtime-abstraction/
    // selector-migration-arc.md.
    "tvm-wasm/Cargo.toml",
    "tvm-wasm/crates/tvm-wasmtime/Cargo.toml",
    // wasmos-host-primitives-w48 — the `-w48` suffix is the §25
    // crate-name-immutability marker for a designated direct-adapter
    // crate. Post-Session-1 TVM slice (2026-10-11) the crate's
    // `[dependencies]` names `wasmos-runtime-select` for the
    // abstraction surface, and `[dev-dependencies]` names
    // `wasmos-runtime-wasmtime-v48` for the bridge-pattern
    // integration test at `tests/tvm_tiered_linker.rs`. The dev-dep
    // use is bridge-shim coverage against the sibling
    // `wasmos-host-primitives` crate — same shape the differential
    // test harnesses above are whitelisted for.
    "cognition/crates/wasmos-host-primitives-w48/Cargo.toml",
    // cognition — nested-workspace root (2026-10-11 consolidation).
    // `cognition/Cargo.toml`'s `[patch."https://github.com/
    // tegmentum/wasmos.git"]` block redirects BOTH `wasmos-runtime-
    // select` AND `wasmos-runtime-wasmtime-v48` from a transitive
    // git dep to the local in-tree checkout — same shape as the
    // tvm-wasm patch block above. (Cognition's own member crates
    // reach v48 only transitively through `wasmos-runtime-select`'s
    // own dep; no member Cargo.toml declares v48 in `[dependencies]`
    // in the strict dep-line sense that this test checks. The one
    // explicit v48 mention in a member is `wasmos-host-primitives-
    // w48`'s `[dev-dependencies]` entry wiring the ADR-0029 escape-
    // hatch bridge in an integration test — a legitimate dev-dep
    // use that doesn't trip the dual-dep rule.) The `[patch]` entry
    // retires when the git-dep tag bumps.
    "cognition/Cargo.toml",
];

#[test]
fn no_consumer_names_both_select_and_adapter() {
    let repo_root = repo_root().expect("locate wasmos repo root");
    let manifests =
        list_git_tracked_manifests(&repo_root).expect("list git-tracked Cargo.toml files");

    let mut violations: Vec<String> = Vec::new();
    for manifest in &manifests {
        let rel = manifest
            .strip_prefix(&repo_root)
            .unwrap_or(manifest.as_path())
            .to_string_lossy()
            .into_owned();
        if WHITELIST.iter().any(|w| rel == *w) {
            continue;
        }

        let text = match std::fs::read_to_string(manifest) {
            Ok(s) => s,
            // Manifests we can't read (permissions, exotic encoding)
            // aren't the test's job to diagnose — the workspace check
            // catches those in the compile pass.
            Err(_) => continue,
        };

        let names_select = mentions_dep(&text, SELECT_DEP);
        if !names_select {
            continue;
        }
        let names_v48 = mentions_dep(&text, V48_DEP);
        let names_edge = mentions_dep(&text, EDGE_DEP);
        if names_v48 || names_edge {
            let named = match (names_v48, names_edge) {
                (true, true) => format!("{V48_DEP} + {EDGE_DEP}"),
                (true, false) => V48_DEP.to_string(),
                (false, true) => EDGE_DEP.to_string(),
                (false, false) => unreachable!(),
            };
            violations.push(format!(
                "  {rel}: names {SELECT_DEP} AND {named} — pick one path (either \
                 program against SelectedRuntime through select, or take the direct \
                 adapter dep and drop select)"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "\nADR-0029 §6.5 dual-dep violations ({} manifest{}):\n{}\n\n\
         Fix by removing the direct wasmos-runtime-wasmtime-* dep and \
         programming against `wasmos_runtime_select::SelectedRuntime` / \
         `SelectedSyncRuntime` / `SelectedSyncInstance` instead. See the \
         2026-09-26 migration in commit 331c1338d for a worked example.",
        violations.len(),
        if violations.len() == 1 { "" } else { "s" },
        violations.join("\n"),
    );
}

/// `git rev-parse --show-toplevel` from the crate directory finds the
/// wasmos root — the runtime/selector crate is a member of the wasmos
/// workspace, so this resolves correctly whether the test runs under
/// `cargo test -p wasmos-runtime-select` at the workspace root or from
/// inside `runtime/selector/`.
fn repo_root() -> Result<PathBuf, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| format!("spawn git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse --show-toplevel failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let path = String::from_utf8(out.stdout)
        .map_err(|e| format!("git output not utf-8: {e}"))?
        .trim()
        .to_string();
    Ok(PathBuf::from(path))
}

/// `git ls-files "*Cargo.toml"` at the repo root. Nested-workspace
/// manifests ARE tracked and appear here — good. Vendored / target /
/// uncommitted files are absent by design.
fn list_git_tracked_manifests(root: &Path) -> Result<Vec<PathBuf>, String> {
    let out = Command::new("git")
        .args(["ls-files", "-z", "*Cargo.toml"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("spawn git ls-files: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| root.join(std::str::from_utf8(s).unwrap_or("").trim()))
        .collect())
}

/// Rough heuristic: the crate name appears at a line start (with
/// optional whitespace), followed by ` = ` or a `.workspace` /
/// `.path` / `.version` accessor. Handles the common shapes:
///
///   wasmos-runtime-select = { workspace = true }
///   wasmos-runtime-select = { path = "..." }
///   wasmos-runtime-select = "0.1"
///   wasmos-runtime-select.workspace = true
///
/// It does NOT parse toml — parsing would need a dev-dep on `toml`,
/// and the false-positive risk is low: a crate name only appears
/// this way in a `[dependencies]` / `[dev-dependencies]` /
/// `[build-dependencies]` block; text mentions in comments start with
/// `#` (not at column 0 for a bare mention). If a manifest ever hits
/// a false positive it can be added to WHITELIST with a note.
fn mentions_dep(manifest: &str, name: &str) -> bool {
    for line in manifest.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with(name) {
            continue;
        }
        let rest = &trimmed[name.len()..];
        if let Some(next) = rest.chars().next() {
            if next == ' ' || next == '=' || next == '\t' || next == '.' {
                return true;
            }
        }
    }
    false
}
