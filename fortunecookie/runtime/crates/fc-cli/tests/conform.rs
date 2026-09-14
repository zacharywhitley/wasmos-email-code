//! Integration tests for `fc conform` — decode the statement as TOML
//! and assert its shape.

use assert_cmd::Command;

#[test]
fn conform_emits_valid_toml_naming_reference_runtime() {
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("conform")
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let parsed: toml::Value = toml::from_str(&stdout).expect("statement is valid TOML");
    assert_eq!(
        parsed.get("runtime").and_then(toml::Value::as_str),
        Some("fortunecookie-reference"),
    );
    // At least one target spec is named — FC-0012 is the CLI spec so
    // the runtime that implements this CLI MUST include it.
    let specs = parsed
        .get("target_specs")
        .and_then(toml::Value::as_array)
        .expect("target_specs is an array");
    assert!(specs.iter().any(|v| v.as_str() == Some("FC-0012")));

    // Algorithms list is non-empty and contains at least EdDSA.
    let algs = parsed
        .get("algorithms")
        .and_then(toml::Value::as_table)
        .and_then(|t| t.get("signature"))
        .and_then(toml::Value::as_array)
        .expect("algorithms.signature is an array");
    assert!(algs.iter().any(|v| v.as_str() == Some("EdDSA")));

    // WIT pins section is present and pins wall-clock.
    let pins = parsed
        .get("wit_pins")
        .and_then(toml::Value::as_table)
        .expect("wit_pins section is present");
    assert!(pins.contains_key("wasi:clocks/wall-clock"));
}
