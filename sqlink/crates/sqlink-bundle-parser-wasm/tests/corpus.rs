//! Cross-adapter drift corpus runner.
//!
//! Reads `wasmos/sqlink/wit/bundle-argv-corpus.json` (via
//! `include_str!`) and validates every entry against the local
//! (wasm-side) parser. The native-side parser at
//! `~/git/sqlink/sqlink-parsers::bundle_cli_argv` is expected to
//! run the SAME corpus through its own parser — a divergence
//! there is a cross-side drift regression.
//!
//! ## Adding a case
//!
//! 1. Add the entry to `bundle-argv-corpus.json` (id, sub, argv,
//!    and either `ok` with the expected fields or `err_contains`
//!    with a substring the parser's error must include).
//! 2. Run `cargo test -p sqlink-bundle-parser-wasm --test corpus`
//!    here — the runner picks up the new case automatically.
//! 3. Add the mirror runner in the native repo (or extend it if
//!    already present) so both sides validate against the same
//!    corpus.
//!
//! ## Not proptest
//!
//! This is a hand-curated corpus, not a property-based fuzz.
//! Two reasons:
//! - Cross-repo comparability is the goal; a fixed corpus is
//!   trivially transportable between the two Rust worlds.
//! - The known-tricky cases (overflow, negative, empty argv,
//!   flag before positional, --name alias) are exactly the
//!   diagnostic surface that regressed on either side in the
//!   past. A fixed corpus locks them in explicitly.
//!
//! A proptest-based drift runner would be a follow-on that
//! sends the same generated inputs through both sides via IPC
//! — future work if a workload asks.

use serde_json::Value;
use sqlink_bundle_parser_wasm::{
    bundle_cli_argv::{parse_build, parse_gc, parse_save},
    duration::parse_duration,
};

const CORPUS_JSON: &str = include_str!("../../../wit/bundle-argv-corpus.json");

#[test]
fn every_corpus_case_matches_local_parser() {
    let corpus: Value = serde_json::from_str(CORPUS_JSON).expect("corpus json parses");
    let cases = corpus
        .get("cases")
        .and_then(Value::as_array)
        .expect("corpus.cases is an array");

    let mut passed = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for case in cases {
        let id = case
            .get("id")
            .and_then(Value::as_str)
            .expect("case.id is a string");
        let sub = case
            .get("sub")
            .and_then(Value::as_str)
            .expect("case.sub is a string");
        let argv_json = case
            .get("argv")
            .and_then(Value::as_array)
            .expect("case.argv is an array");
        let argv: Vec<&str> = argv_json
            .iter()
            .map(|v| v.as_str().expect("argv element is a string"))
            .collect();

        let result: Result<Value, String> = match sub {
            "save" => parse_save(&argv).map(|v| serde_json::json!({
                "name": v.name,
                "no_build": v.no_build,
            })),
            "build" => parse_build(&argv).map(|v| serde_json::json!({
                "name": v.name,
                "target": v.target,
            })),
            "gc" => parse_gc(&argv).map(|v| serde_json::json!({
                "keep_last": v.keep_last,
                "older_than": v.older_than,
            })),
            "duration" => {
                if argv.len() != 1 {
                    Err(format!(
                        "corpus case {id}: duration expects a single-element argv, got {}",
                        argv.len()
                    ))
                } else {
                    parse_duration(argv[0]).map(|n| serde_json::json!(n))
                }
            }
            other => panic!("corpus case {id}: unknown sub {other:?}"),
        };

        // Check against expected outcome.
        if let Some(expected_ok) = case.get("ok") {
            match &result {
                Ok(actual) => {
                    if actual != expected_ok {
                        failures.push(format!(
                            "{id}: parsed value differs\n  expected: {expected_ok}\n  actual:   {actual}",
                        ));
                    } else {
                        passed += 1;
                    }
                }
                Err(e) => {
                    failures.push(format!(
                        "{id}: expected Ok({expected_ok}), got Err({e})",
                    ));
                }
            }
        } else if let Some(expected_err) = case.get("err_contains").and_then(Value::as_str) {
            match &result {
                Ok(v) => {
                    failures.push(format!(
                        "{id}: expected Err containing {expected_err:?}, got Ok({v})",
                    ));
                }
                Err(e) => {
                    if !e.contains(expected_err) {
                        failures.push(format!(
                            "{id}: err does not contain {expected_err:?}\n  actual: {e}",
                        ));
                    } else {
                        passed += 1;
                    }
                }
            }
        } else {
            panic!("corpus case {id}: neither 'ok' nor 'err_contains' set");
        }
    }

    assert!(
        failures.is_empty(),
        "\n{} corpus case(s) failed (of {} total; {} passed):\n\n{}\n",
        failures.len(),
        cases.len(),
        passed,
        failures.join("\n\n"),
    );
    // Sanity: the corpus isn't empty.
    assert!(passed > 0, "corpus must contain at least one case");
}
