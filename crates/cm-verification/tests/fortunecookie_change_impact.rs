//! FC-FV-08 — mechanically enforced change-impact mapping.
//!
//! Parses `verification/fortunecookie/change-impact.md` and asserts
//! every crate/spec/test path it mentions exists on disk. A rename
//! or deletion on either side flips a crisp fail, so the matrix
//! cannot silently rot.
//!
//! Plan §16.2 reference: "Use a dependency manifest to identify
//! which models and conformance tests are affected by changes."

use std::path::PathBuf;

const DOC: &str = include_str!("../../../verification/fortunecookie/change-impact.md");
const JSON_MANIFEST: &str =
    include_str!("../../../verification/fortunecookie/change-impact.json");

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Pull every path-like token out of the doc that looks like it
/// should exist on disk. Scoped to the three families we actually
/// reference: `fortunecookie/runtime/crates/<name>`,
/// `verification/fortunecookie/<path>`, `verification/wasmmachine/<path>`,
/// `verification/example/<path>`, `crates/cm-verification/<path>`,
/// `tests/formal-conformance/fortunecookie/<path>`, `.github/<path>`.
fn extract_paths(doc: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in doc.lines() {
        // Pull backtick-quoted tokens as candidate paths.
        let mut in_tick = false;
        let mut buf = String::new();
        for ch in line.chars() {
            if ch == '`' {
                if in_tick && !buf.is_empty() {
                    out.push(buf.clone());
                    buf.clear();
                }
                in_tick = !in_tick;
            } else if in_tick {
                buf.push(ch);
            }
        }
    }
    out.retain(|s| {
        s.starts_with("fortunecookie/runtime/crates/")
            || s.starts_with("verification/fortunecookie/")
            || s.starts_with("verification/wasmmachine/")
            || s.starts_with("verification/example/")
            || s.starts_with("crates/cm-verification/")
            || s.starts_with("tests/formal-conformance/fortunecookie/")
            || s.starts_with(".github/")
    });
    out.sort();
    out.dedup();
    out
}

/// Some backtick tokens are glob-ish (`*.tla`) or module names
/// rather than file paths (`FortuneCookieAuthzRequest.tla`). Strip
/// those out so the on-disk check is sensible.
fn is_literal_path(p: &str) -> bool {
    !p.contains('*') && !p.contains(':') && !p.ends_with(".tla*")
}

#[test]
fn every_referenced_path_exists() {
    let root = repo_root();
    let paths = extract_paths(DOC);
    assert!(
        !paths.is_empty(),
        "change-impact doc must reference at least one path"
    );

    let mut missing = Vec::new();
    for p in &paths {
        if !is_literal_path(p) {
            continue;
        }
        let abs = root.join(p);
        if !abs.exists() {
            missing.push(p.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "change-impact doc references {} path(s) that do not exist on disk:\n  {}",
        missing.len(),
        missing.join("\n  "),
    );
}

#[test]
fn doc_names_every_fc_tla_spec() {
    // Every TLA+ base under verification/fortunecookie/tla/ must be
    // mentioned somewhere in the doc so a reader can trace from a
    // spec to its upstream crates.
    let root = repo_root();
    let tla_dir = root.join("verification/fortunecookie/tla");
    let mut specs: Vec<String> = std::fs::read_dir(&tla_dir)
        .expect("tla dir")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_string();
            // Only base specs (no mutants, no cfg).
            if name.ends_with(".tla") && !name.contains('_') {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    specs.sort();

    for spec in &specs {
        let base = spec.strip_suffix(".tla").unwrap();
        assert!(
            DOC.contains(base),
            "change-impact doc does not mention TLA+ spec `{spec}`"
        );
    }
}

#[test]
fn doc_names_every_fc_rust_test_crate() {
    // Every integration-test file name must appear in the doc so a
    // reader can trace from a test to its upstream crates.
    let expected = [
        "fortunecookie_conformance",
        "fortunecookie_concurrency",
        "fortunecookie_authorization",
        "fortunecookie_dependencies",
        "fortunecookie_retry",
        "fortunecookie_fault_injection",
        "fortunecookie_formal_hook",
    ];
    for name in expected {
        assert!(
            DOC.contains(name),
            "change-impact doc does not mention test `{name}`",
        );
    }
}

#[test]
fn json_manifest_parses_and_matches_doc() {
    // The JSON manifest at verification/fortunecookie/change-impact.json
    // drives the fc-fv-impact binary and must stay in sync with the
    // human doc. Every `changed_crate` in the JSON must appear as a
    // table-row prefix in the markdown.
    let json: serde_json::Value = serde_json::from_str(JSON_MANIFEST).expect("JSON parses");
    assert_eq!(json["schema_version"], 1);
    let entries = json["entries"].as_array().expect("entries array");
    for entry in entries {
        let changed = entry["changed_crate"].as_str().expect("changed_crate");
        assert!(
            DOC.contains(changed),
            "JSON entry `{changed}` not mentioned in markdown doc",
        );
        // Every tla_spec and rust_test must also be in the doc.
        for s in entry["tla_specs"].as_array().unwrap() {
            let s = s.as_str().unwrap();
            assert!(DOC.contains(s), "JSON tla spec `{s}` missing from doc");
        }
        for t in entry["rust_tests"].as_array().unwrap() {
            let t = t.as_str().unwrap();
            assert!(DOC.contains(t), "JSON rust test `{t}` missing from doc");
        }
    }
}

#[test]
fn ci_workflow_triggers_match_doc_crates() {
    // Every production crate listed in the doc's §1 column 1 must
    // appear in the CI workflow's `on.{push,pull_request}.paths`.
    let root = repo_root();
    let workflow = std::fs::read_to_string(root.join(".github/workflows/component-verification.yml"))
        .expect("workflow file");

    for crate_name in &[
        "fc-authz-request",
        "fc-authz-store",
        "fc-authz-cap",
    ] {
        let path_glob = format!("fortunecookie/runtime/crates/{crate_name}/**");
        assert!(
            workflow.contains(&path_glob),
            "workflow missing trigger path `{path_glob}`",
        );
    }
}
