//! End-to-end tests for `fc-model` — write model / rule /
//! identity / grant-set JSON to a tempdir, invoke the binary, and
//! check the exit code + captured output.

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

fn tempdir(prefix: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{prefix}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn write_file(dir: &std::path::Path, name: &str, contents: &str) -> PathBuf {
    let p = dir.join(name);
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(contents.as_bytes()).unwrap();
    p
}

fn bin() -> PathBuf {
    // Cargo runs integration tests with CARGO_BIN_EXE_<name>
    // pointing at the compiled binary. Same trick assert_cmd uses,
    // hand-rolled here so this crate does not need a dev-dep on it.
    PathBuf::from(env!("CARGO_BIN_EXE_fc-model"))
}

/// A compiled model with `user` + `read` capability + a resource
/// named `path`. Used by every scenario below so they share one
/// deterministic model id.
fn compiled_model_json() -> String {
    use security_model_core::{
        compile, CapabilityDef, ModelSource, PrincipalType, ResourceDef, SecurityModel,
    };
    let m = compile(&ModelSource {
        model: SecurityModel {
            namespace: "ai.tegmentum.test".into(),
            version: "1.0.0".into(),
            principals: vec![PrincipalType {
                name: "user".into(),
            }],
            attributes: Vec::new(),
            relationships: Vec::new(),
            resources: vec![ResourceDef {
                name: "path".into(),
                wit_type: "wasi:fs/types.path".into(),
            }],
            capabilities: vec![CapabilityDef {
                operation: "wasi:fs/read@1.0.0".into(),
                resource_parameter: Some("path".into()),
            }],
        },
    })
    .unwrap();
    serde_json::to_string_pretty(&m).unwrap()
}

// ── inspect ──────────────────────────────────────────────────────

#[test]
fn inspect_reports_model_vocabulary_in_json() {
    let dir = tempdir("fc-model-inspect");
    let model = write_file(&dir, "model.json", &compiled_model_json());

    let out = Command::new(bin())
        .arg("inspect")
        .arg("--model")
        .arg(&model)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json out");
    assert_eq!(report["namespace"], "ai.tegmentum.test");
    assert_eq!(report["principals"][0], "user");
    assert_eq!(
        report["capabilities"][0]["operation"],
        "wasi:fs/read@1.0.0"
    );
    assert_eq!(
        report["capabilities"][0]["resource_parameter"],
        "path"
    );

    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn inspect_accepts_package_directory_with_wit() {
    // Build a security-model/ package with model.toml + wit/root.wit,
    // point `fc-model inspect --model <dir>` at it, and confirm the
    // WIT-extracted capabilities land in the report.
    let dir = tempdir("fc-model-inspect-package");
    let pkg = dir.join("security-model");
    std::fs::create_dir_all(pkg.join("wit")).unwrap();

    let model_toml = r#"
namespace = "ai.tegmentum.git"
version = "1.0.0"
attributes = []
relationships = []
resources = []
capabilities = []

[[principals]]
name = "user"
"#;
    write_file(&pkg, "model.toml", model_toml);
    let wit = r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(repository: string) -> u32;
    write: func(repository: string, data: list<u8>);
}

world root {
    import repository;
}
"#;
    write_file(&pkg.join("wit"), "root.wit", wit);

    let out = Command::new(bin())
        .arg("inspect")
        .arg("--model")
        .arg(&pkg)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ops: Vec<&str> = report["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["operation"].as_str().unwrap())
        .collect();
    assert!(ops.contains(&"tegmentum:git/repository.read@1.0.0"));
    assert!(ops.contains(&"tegmentum:git/repository.write@1.0.0"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_accepts_raw_toml_source() {
    // A TOML source file — no pre-compilation — should flow
    // through the fallback path in load_or_compile_model, be
    // compiled on the fly, and render the vocabulary.
    let dir = tempdir("fc-model-inspect-toml");
    let toml_src = r#"
namespace = "ai.tegmentum.demo"
version = "1.0.0"

[[principals]]
name = "user"

[[attributes]]
principal = "user"
name = "verified"
ty = "bool"

[[relationships]]
name = "member-of"
from = "user"
to = "user"

[[resources]]
name = "repo"
wit_type = "demo:git/types.repo"

[[capabilities]]
operation = "demo:git/repo.read@1.0.0"
resource_parameter = "repo"
"#;
    let path = write_file(&dir, "model.toml", toml_src);

    let out = Command::new(bin())
        .arg("inspect")
        .arg("--model")
        .arg(&path)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["namespace"], "ai.tegmentum.demo");
    assert_eq!(report["capabilities"][0]["operation"], "demo:git/repo.read@1.0.0");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn inspect_missing_model_file_exits_config() {
    let missing = std::env::temp_dir().join("fc-model-does-not-exist.json");
    let _ = std::fs::remove_file(&missing);
    let status = Command::new(bin())
        .arg("inspect")
        .arg("--model")
        .arg(&missing)
        .status()
        .expect("spawn fc-model");
    assert_eq!(status.code(), Some(65));
}

// ── eval ────────────────────────────────────────────────────────

#[test]
fn eval_allows_when_rule_matches() {
    let dir = tempdir("fc-model-eval-allow");
    let model_json = compiled_model_json();
    let model = write_file(&dir, "model.json", &model_json);

    // `all { }` — vacuously true — always allows.
    let rule = write_file(
        &dir,
        "rule.json",
        r#"{ "kind": "all", "children": [] }"#,
    );

    // Identity with `user:alice` and no attributes / relationships.
    let identity = write_file(
        &dir,
        "identity.json",
        r#"{
            "principal": { "principal_type": "user", "id": "alice" },
            "attributes": {},
            "relationships": []
        }"#,
    );

    let out = Command::new(bin())
        .arg("eval")
        .arg("--model")
        .arg(&model)
        .arg("--rule")
        .arg(&rule)
        .arg("--identity")
        .arg(&identity)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["decision"], "allow");
    assert_eq!(report["rule_kind"], "all");
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&rule);
    let _ = std::fs::remove_file(&identity);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn eval_denies_and_returns_exit_1_when_rule_deny() {
    let dir = tempdir("fc-model-eval-deny");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    // `any { }` — vacuously false.
    let rule = write_file(&dir, "rule.json", r#"{ "kind": "any", "children": [] }"#);
    let identity = write_file(
        &dir,
        "identity.json",
        r#"{
            "principal": { "principal_type": "user", "id": "alice" },
            "attributes": {},
            "relationships": []
        }"#,
    );
    let status = Command::new(bin())
        .arg("eval")
        .arg("--model")
        .arg(&model)
        .arg("--rule")
        .arg(&rule)
        .arg("--identity")
        .arg(&identity)
        .status()
        .expect("spawn fc-model");
    assert_eq!(status.code(), Some(1));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&rule);
    let _ = std::fs::remove_file(&identity);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn eval_uses_predicate_mock_flag() {
    let dir = tempdir("fc-model-eval-predicate");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let rule = write_file(
        &dir,
        "rule.json",
        r#"{ "kind": "predicate", "id": "cool" }"#,
    );
    let identity = write_file(
        &dir,
        "identity.json",
        r#"{
            "principal": { "principal_type": "user", "id": "alice" },
            "attributes": {},
            "relationships": []
        }"#,
    );

    let out = Command::new(bin())
        .arg("eval")
        .arg("--model")
        .arg(&model)
        .arg("--rule")
        .arg(&rule)
        .arg("--identity")
        .arg(&identity)
        .arg("--predicate")
        .arg("cool=allow")
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["decision"], "allow");
    assert_eq!(report["rule_kind"], "predicate");
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&rule);
    let _ = std::fs::remove_file(&identity);
    let _ = std::fs::remove_dir(&dir);
}

// ── explain ─────────────────────────────────────────────────────

#[test]
fn explain_renders_trace_tree_with_short_circuit_evidence() {
    let dir = tempdir("fc-model-explain");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    // A two-child All whose first child is `any {}` (vacuous deny)
    // -> the whole All denies at the first child, and the explain
    // trace should list exactly one child under the root.
    let rule = write_file(
        &dir,
        "rule.json",
        r#"{
            "kind": "all",
            "children": [
                { "kind": "any", "children": [] },
                { "kind": "predicate", "id": "trap" }
            ]
        }"#,
    );
    let identity = write_file(
        &dir,
        "identity.json",
        r#"{
            "principal": { "principal_type": "user", "id": "alice" },
            "attributes": {},
            "relationships": []
        }"#,
    );

    let out = Command::new(bin())
        .arg("explain")
        .arg("--model")
        .arg(&model)
        .arg("--rule")
        .arg(&rule)
        .arg("--identity")
        .arg(&identity)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(!out.status.success(), "expected Deny exit (1)");
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["decision"], "deny");
    // Root is `all` and MUST list exactly one child (the vacuous
    // `any` at position 0) — evidence of short-circuit before the
    // trap predicate was reached.
    assert_eq!(report["trace"]["root"]["kind"], "all");
    assert_eq!(report["trace"]["root"]["children"].as_array().unwrap().len(), 1);

    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&rule);
    let _ = std::fs::remove_file(&identity);
    let _ = std::fs::remove_dir(&dir);
}

// ── visualize ───────────────────────────────────────────────────

#[test]
fn visualize_dot_output_is_valid_digraph() {
    let dir = tempdir("fc-model-visualize-dot");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let out = Command::new(bin())
        .arg("visualize")
        .arg("--model")
        .arg(&model)
        .arg("--format")
        .arg("dot")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.starts_with("digraph security_model"));
    assert!(s.contains("principal:user"));
    assert!(s.contains("resource:path"));
    assert!(s.contains("cap:wasi:fs/read@1.0.0"));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn visualize_mermaid_output_starts_with_flowchart() {
    let dir = tempdir("fc-model-visualize-mmd");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let out = Command::new(bin())
        .arg("visualize")
        .arg("--model")
        .arg(&model)
        .arg("--format")
        .arg("mermaid")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("flowchart TB"));
    assert!(s.contains("p_user"));
    assert!(s.contains("r_path"));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn visualize_unknown_format_exits_config() {
    let dir = tempdir("fc-model-visualize-bad");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let status = Command::new(bin())
        .arg("visualize")
        .arg("--model")
        .arg(&model)
        .arg("--format")
        .arg("svg")
        .status()
        .expect("spawn fc-model");
    assert_eq!(status.code(), Some(65));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

// ── generate-sdk ────────────────────────────────────────────────

#[test]
fn generate_sdk_rust_produces_a_module_with_capabilities() {
    let dir = tempdir("fc-model-gensdk");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let out = Command::new(bin())
        .arg("generate-sdk")
        .arg("--model")
        .arg(&model)
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("pub mod ai_tegmentum_test"));
    assert!(s.contains("pub const MODEL_ID"));
    assert!(s.contains("pub const WASI_FS_READ: &str = \"wasi:fs/read@1.0.0\";"));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn generate_sdk_module_override_wins() {
    let dir = tempdir("fc-model-gensdk-override");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let out = Command::new(bin())
        .arg("generate-sdk")
        .arg("--model")
        .arg(&model)
        .arg("--module")
        .arg("my_custom_name")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("pub mod my_custom_name {"));
    assert!(!s.contains("pub mod ai_tegmentum_test"));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn generate_sdk_typescript_produces_es_module() {
    let dir = tempdir("fc-model-gensdk-ts");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let out = Command::new(bin())
        .arg("generate-sdk")
        .arg("--model")
        .arg(&model)
        .arg("--language")
        .arg("typescript")
        .output()
        .expect("spawn fc-model");
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("export const MODEL_ID"));
    assert!(s.contains("export const capabilities = {"));
    assert!(s.contains("\"wasi:fs/read@1.0.0\""));
    assert!(s.contains(
        "export type Capability = typeof capabilities[keyof typeof capabilities];"
    ));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn generate_sdk_unknown_language_exits_config() {
    let dir = tempdir("fc-model-gensdk-bad");
    let model = write_file(&dir, "model.json", &compiled_model_json());
    let status = Command::new(bin())
        .arg("generate-sdk")
        .arg("--model")
        .arg(&model)
        .arg("--language")
        .arg("python")
        .status()
        .expect("spawn fc-model");
    assert_eq!(status.code(), Some(65));
    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_dir(&dir);
}

// ── attenuate ────────────────────────────────────────────────────

#[test]
fn attenuate_allow_binds_child_to_parent() {
    use security_model_core::compile;
    // Compile once through code so we can pull the capability id
    // out for the grant JSON — no way to know the id ahead of time
    // without the compiler.
    let model_json = compiled_model_json();
    let m: security_model_core::CompiledModel = serde_json::from_str(&model_json).unwrap();
    let cap = m.capability_id("wasi:fs/read@1.0.0").unwrap();
    let _ = compile;
    let cap_hex = cap.to_string();

    let dir = tempdir("fc-model-attenuate-allow");
    let model = write_file(&dir, "model.json", &model_json);
    // Parent grants unbounded read; child asks for read scoped to /etc.
    let parent = write_file(
        &dir,
        "parent.json",
        &format!(
            r#"{{ "grants": [ {{ "capability": "{cap_hex}" }} ] }}"#,
        ),
    );
    let child = write_file(
        &dir,
        "child.json",
        &format!(
            r#"{{ "grants": [ {{ "capability": "{cap_hex}", "resource": "/etc" }} ] }}"#,
        ),
    );

    let out = Command::new(bin())
        .arg("attenuate")
        .arg("--model")
        .arg(&model)
        .arg("--parent")
        .arg(&parent)
        .arg("--child")
        .arg(&child)
        .arg("--json")
        .output()
        .expect("spawn fc-model");
    assert!(
        out.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["decision"], "allow");
    assert_eq!(report["summary"]["bindings"][0]["child"]["resource"], "/etc");

    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&parent);
    let _ = std::fs::remove_file(&child);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn attenuate_deny_returns_exit_1() {
    let model_json = compiled_model_json();
    let m: security_model_core::CompiledModel = serde_json::from_str(&model_json).unwrap();
    let cap = m.capability_id("wasi:fs/read@1.0.0").unwrap();
    let cap_hex = cap.to_string();

    let dir = tempdir("fc-model-attenuate-deny");
    let model = write_file(&dir, "model.json", &model_json);
    // Parent scoped to /etc; child widens to /var.
    let parent = write_file(
        &dir,
        "parent.json",
        &format!(
            r#"{{ "grants": [ {{ "capability": "{cap_hex}", "resource": "/etc" }} ] }}"#,
        ),
    );
    let child = write_file(
        &dir,
        "child.json",
        &format!(
            r#"{{ "grants": [ {{ "capability": "{cap_hex}", "resource": "/var" }} ] }}"#,
        ),
    );

    let status = Command::new(bin())
        .arg("attenuate")
        .arg("--model")
        .arg(&model)
        .arg("--parent")
        .arg(&parent)
        .arg("--child")
        .arg(&child)
        .status()
        .expect("spawn fc-model");
    assert_eq!(status.code(), Some(1));

    let _ = std::fs::remove_file(&model);
    let _ = std::fs::remove_file(&parent);
    let _ = std::fs::remove_file(&child);
    let _ = std::fs::remove_dir(&dir);
}
