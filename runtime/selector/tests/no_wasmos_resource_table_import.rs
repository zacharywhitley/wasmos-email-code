//! Engine-independence arc Slice 5 gate: no non-adapter crate in
//! the workspace may name `wasmos_runtime_api::ResourceTable`.
//!
//! Rationale: the WasmOS Runtime API Redesign proposal §12
//! argues WasmOS should hide `ResourceTable` — consumers reach
//! for `Resource<T>` / `ResourceAny` handles + the WIT-typed
//! accessors (`HostCallContext::new_typed_resource` /
//! `typed_resource_rep`) instead. The type is `#[doc(hidden)]`
//! as of `ce50c521a`, but hiding from docs isn't compile-time
//! enforcement. This test greps every git-tracked Rust file for
//! the string and fails if any non-whitelisted file mentions it.
//!
//! False-positive tolerance: the check matches literal
//! `wasmos_runtime_api::ResourceTable` (module-qualified). A
//! bare `ResourceTable` mention could be `wasmtime::component::
//! ResourceTable` or `wasmcm_resources::ResourceTable` (both
//! legitimate and unrelated) so we don't flag those.
//!
//! Sibling to `no_direct_adapter_dep.rs`: same discipline
//! (grep every Cargo/rs, whitelist documented exceptions).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Files that legitimately name `wasmos_runtime_api::ResourceTable`:
/// the type's own definition + tests + the adapter code that
/// implements it.
const WHITELIST: &[&str] = &[
    "runtime/api/src/lib.rs",
    "runtime/api/src/resource.rs",
    // The v48 + edge adapters hand back resource-table state
    // internally; this is the adapter side of the boundary the
    // consumer-side hide is protecting.
    "runtime/wasmtime/v48/src/host_state.rs",
    "runtime/wasmtime/v48/src/sync_store_state.rs",
    "runtime/wasmtime/edge/src/host_state.rs",
    // This test file itself.
    "runtime/selector/tests/no_wasmos_resource_table_import.rs",
];

const FORBIDDEN_TOKEN: &str = "wasmos_runtime_api::ResourceTable";

#[test]
fn no_consumer_imports_wasmos_resource_table() {
    let repo_root = repo_root().expect("locate wasmos repo root");
    let rust_files = list_git_tracked_rust_files(&repo_root)
        .expect("list git-tracked .rs files");

    let mut violations: Vec<String> = Vec::new();
    for f in &rust_files {
        let rel = f
            .strip_prefix(&repo_root)
            .unwrap_or(f.as_path())
            .to_string_lossy()
            .into_owned();
        if WHITELIST.iter().any(|w| rel == *w) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            if line.contains(FORBIDDEN_TOKEN) {
                // Skip comment-only mentions (rustdoc, `//`), but
                // catch real `use` / type references. A trimmed
                // line starting with `//` or `//!` or `///` is a
                // comment.
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                violations.push(format!("  {rel}:{}: {}", idx + 1, line.trim()));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "\nEngine-independence arc Slice 5 violations \
         ({} occurrence{}):\n{}\n\n\
         Fix by reaching for `Resource<T>` / `ResourceAny` handles + \
         the WIT-typed accessors (`HostCallContext::new_typed_resource` / \
         `typed_resource_rep`) instead of naming ResourceTable directly. \
         The type is `#[doc(hidden)]` as of `ce50c521a` for exactly this \
         reason. See docs/design/runtime-abstraction/\
         engine-independence-arc.md Slice 5.",
        violations.len(),
        if violations.len() == 1 { "" } else { "s" },
        violations.join("\n"),
    );
}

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
    Ok(PathBuf::from(
        String::from_utf8(out.stdout)
            .map_err(|e| format!("git output not utf-8: {e}"))?
            .trim(),
    ))
}

fn list_git_tracked_rust_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let out = Command::new("git")
        .args(["ls-files", "-z", "*.rs"])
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
