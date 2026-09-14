//! `wasmcm validate --against <world.wit> <component.wasm>` — check
//! that a component satisfies a declared WIT world.
//!
//! The pure walker (world-satisfaction comparison + subtype check)
//! lives in [`wasmcm_tools_core::validate_against`] so the guest can
//! share it. This module keeps only the filesystem-flavored bits:
//!
//! * reading component / WIT files off disk;
//! * calling [`wit_parser::Resolve::push_path`] so a sibling `deps/`
//!   tree pulls in transitive `use` clauses (the guest's
//!   `push_str`-only path can't do this);
//! * the "missing deps/" hint that upgrades wit-parser's raw
//!   "unresolved package" bail into an actionable diagnostic.

use std::fmt::Write as _;
use std::path::Path;

use wit_parser::Resolve;

pub use wasmcm_tools_core::validate_against::AgainstError as CoreAgainstError;

/// Public entry point — read `component_path`, parse `wit_path`, and
/// check that the component satisfies the declared world.
///
/// # Errors
///
/// * [`AgainstError::Io`] — file read failed.
/// * [`AgainstError::Parse`] — component-parse failed.
/// * [`AgainstError::WitParse`] — WIT file parse failed.
/// * [`AgainstError::WitWorld`] — no unique world could be selected.
/// * [`AgainstError::Mismatch`] — one or more world-satisfaction
///   diagnostics were produced.
pub fn validate_against(component_path: &Path, wit_path: &Path) -> Result<(), AgainstError> {
    let bytes = std::fs::read(component_path)?;

    let mut resolve = Resolve::default();
    let (pkg_id, _sources) = resolve.push_path(wit_path).map_err(|e| {
        // wit-parser's failure on a standalone `.wit` that pulls in
        // `use wasi:io/poll` etc. is a raw "package not found" message —
        // upgrade it to a hint that names the offending `use` clauses
        // and points at the deps/ layout. See `missing_deps_hint`.
        let raw = format!("{e:#}");
        if let Some(hint) = missing_deps_hint(wit_path, &raw) {
            AgainstError::WitParse(hint)
        } else {
            AgainstError::WitParse(raw)
        }
    })?;
    let world_id = resolve
        .select_world(&[pkg_id], None)
        .map_err(|e| AgainstError::WitWorld(format!("{e:#}")))?;

    wasmcm_tools_core::validate_against::validate_against_resolve(&bytes, &resolve, world_id)
        .map_err(AgainstError::from)
}

/// If `err` looks like wit-parser's "unresolved package" bail on a
/// standalone `.wit` that has `use ns:pkg/…` clauses, build the
/// actionable "you need a deps/ tree" message. Returns `None` otherwise
/// so the caller falls back on the raw error text.
///
/// The heuristic:
/// * the input path must be a `.wit` file (not a directory);
/// * the wit-parser error string must contain a marker word we've seen
///   on unresolved dependencies (`unresolved`, `not found`, `unknown`);
/// * scan the file text for `use <ns>:<pkg>/…;` clauses so the hint
///   can list what triggered the failure.
fn missing_deps_hint(path: &Path, raw_err: &str) -> Option<String> {
    // Only trigger on single-file `.wit` inputs.
    if path.is_dir() {
        return None;
    }
    if path.extension().and_then(|e| e.to_str()) != Some("wit") {
        return None;
    }
    let lower = raw_err.to_ascii_lowercase();
    if !(lower.contains("unresolved")
        || lower.contains("not found")
        || lower.contains("unknown")
        || lower.contains("no package"))
    {
        return None;
    }
    let src = std::fs::read_to_string(path).ok()?;
    let mut uses: Vec<String> = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("use ")
            .or_else(|| t.strip_prefix("import "))
            .or_else(|| t.strip_prefix("export "));
        let Some(rest) = rest else { continue };
        let end = rest.find([';', '{']).unwrap_or(rest.len());
        let name = rest[..end].trim();
        if name.is_empty() || !name.contains(':') {
            continue;
        }
        if !uses.iter().any(|u| u == name) {
            uses.push(name.to_owned());
        }
    }
    if uses.is_empty() {
        return None;
    }
    let mut dep_dirs: Vec<String> = Vec::new();
    for u in &uses {
        let head = u.split('@').next().unwrap_or(u);
        let pkg = head.split('/').next().unwrap_or(head);
        let dashed = pkg.replace(':', "-");
        if !dep_dirs.iter().any(|d| d == &dashed) {
            dep_dirs.push(dashed);
        }
    }
    let disp = path.display();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("world.wit");
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{disp} references external packages that require a WIT deps/ tree"
    );
    let _ = writeln!(out, "     found:  {}", uses.join(", "));
    out.push_str("     hint:   place ");
    out.push_str(file_name);
    out.push_str(" inside a directory tree like:\n");
    out.push_str("             my-wit/\n");
    let _ = writeln!(out, "               {file_name}");
    for d in &dep_dirs {
        let _ = writeln!(out, "               deps/{d}/");
    }
    out.push_str("             then run: wasmcm validate --against my-wit/ ...");
    Some(out)
}

/// Error surface for `--against` — a superset of the tools-core
/// variant that adds an `Io` case for filesystem reads.
#[derive(thiserror::Error, Debug)]
pub enum AgainstError {
    /// Component parse failed.
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    /// File read failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// `wit-parser` failed to parse the `--against` file.
    #[error("wit parse: {0}")]
    WitParse(String),
    /// `wit-parser` succeeded but no unique world could be selected.
    #[error("wit world: {0}")]
    WitWorld(String),
    /// World-satisfaction diagnostics — one per missing / mismatched
    /// import or export.
    #[error("component does not satisfy declared world:\n  {}", .0.join("\n  "))]
    Mismatch(Vec<String>),
}

impl From<CoreAgainstError> for AgainstError {
    fn from(e: CoreAgainstError) -> Self {
        match e {
            CoreAgainstError::Parse(p) => AgainstError::Parse(p),
            CoreAgainstError::WitParse(s) => AgainstError::WitParse(s),
            CoreAgainstError::WitWorld(s) => AgainstError::WitWorld(s),
            CoreAgainstError::Mismatch(v) => AgainstError::Mismatch(v),
        }
    }
}

#[cfg(test)]
mod tests {
    //! CLI-level unit tests focused on the pieces of `validate_against`
    //! that only make sense with a filesystem — the missing-deps hint.
    //! Full walker-behavior coverage lives in
    //! `wasmcm-tools-core/src/{subtype,validate_against}.rs`.
    use super::*;

    #[test]
    fn missing_deps_hint_on_bare_wit_with_uses_produces_actionable_message() {
        let tmp = std::env::temp_dir().join(format!(
            "wasmcm-validate-hint-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos()),
        ));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        let path = tmp.join("world.wit");
        std::fs::write(
            &path,
            "package fake:demo;\n\
             world w {\n\
                 use wasi:io/poll@0.2.3;\n\
                 use wasi:clocks/wall-clock@0.2.3;\n\
                 export tick: func();\n\
             }\n",
        )
        .unwrap();

        let raw = "package wasi:io not found among known packages";
        let hint = missing_deps_hint(&path, raw).expect("hint should fire");
        assert!(hint.contains("deps/"), "hint missing deps/ layout: {hint}");
        assert!(
            hint.contains("wasi:io/poll"),
            "hint missing use clause: {hint}"
        );
        assert!(
            hint.contains("wasi:clocks/wall-clock"),
            "hint missing use clause: {hint}"
        );
        assert!(
            hint.contains("deps/wasi-io/"),
            "hint missing dep dir: {hint}"
        );
        assert!(
            hint.contains("deps/wasi-clocks/"),
            "hint missing dep dir: {hint}"
        );
    }

    #[test]
    fn missing_deps_hint_returns_none_when_error_string_is_unrelated() {
        let tmp = std::env::temp_dir().join("wasmcm-validate-hint-noop");
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("world.wit");
        std::fs::write(&path, "package fake:demo;\nworld w {}\n").unwrap();
        let raw = "some totally unrelated parse error";
        assert!(missing_deps_hint(&path, raw).is_none());
    }
}
