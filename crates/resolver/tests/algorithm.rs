//! Integration tests for the Layer 3 resolver algorithm.
//!
//! Every test is a scenario transcribed directly from ADR 0001
//! Layer 3 or its Decided #4 tiebreak clause. Test names use snake
//! case rather than kebab so cargo picks them up naturally.

use std::collections::HashMap;

use wasmos_resolver::{
    resolve, CapabilityEntry, CapabilitySet, ProviderManifest, ResolveConfig,
    ResolveError,
};

/// Convenience: build a CapabilitySet where every named capability is
/// `available` (and marked `native` too — the algorithm never reads
/// `native` but this keeps the fixtures honest).
fn caps(available: &[&str]) -> CapabilitySet {
    CapabilitySet {
        entries: available
            .iter()
            .map(|n| CapabilityEntry {
                name: (*n).to_string(),
                native: true,
                available: true,
                provider: None,
            })
            .collect(),
        source: "test".to_string(),
    }
}

fn provider(
    name: &str,
    requires: &[&str],
    enhanced_by: &[&str],
    provides: &[&str],
    priority: u32,
) -> ProviderManifest {
    ProviderManifest {
        name: name.to_string(),
        requires: requires.iter().map(|s| s.to_string()).collect(),
        enhanced_by: enhanced_by.iter().map(|s| s.to_string()).collect(),
        provides: provides.iter().map(|s| s.to_string()).collect(),
        priority,
    }
}

fn config() -> ResolveConfig {
    ResolveConfig {
        preferred: HashMap::new(),
    }
}

/// Happy path — two providers of one interface, only one has all its
/// requires met. The eligible one wins.
#[test]
fn happy_path_filters_by_requires() {
    let cs = caps(&["wasm:mvp"]);
    let providers = vec![
        provider("adapter-a", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        // needs wasm:gc which isn't available — must be filtered out
        provider(
            "adapter-b",
            &["wasm:mvp", "wasm:gc"],
            &[],
            &["wasmos:runtime/core"],
            200,
        ),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    assert_eq!(resolved.bindings.len(), 1);
    assert_eq!(resolved.bindings[0].interface, "wasmos:runtime/core");
    assert_eq!(resolved.bindings[0].provider, "adapter-a");
}

/// Two eligible providers; the one matching more `enhanced-by`
/// capabilities wins, regardless of priority.
#[test]
fn enhanced_by_ranking_wins_over_priority() {
    let cs = caps(&["wasm:mvp", "wasm:simd", "wasm:gc"]);
    let providers = vec![
        provider(
            "adapter-plain",
            &["wasm:mvp"],
            &[],
            &["wasmos:runtime/core"],
            999, // enormous priority — must NOT win, because enhanced-by dominates
        ),
        provider(
            "adapter-rich",
            &["wasm:mvp"],
            &["wasm:simd", "wasm:gc"],
            &["wasmos:runtime/core"],
            1,
        ),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "adapter-rich");
}

/// Two eligible providers with equal enhanced-by counts. Priority
/// breaks the tie (numerically higher wins).
#[test]
fn priority_breaks_enhanced_by_tie() {
    let cs = caps(&["wasm:mvp", "wasm:simd"]);
    let providers = vec![
        provider(
            "adapter-low",
            &["wasm:mvp"],
            &["wasm:simd"],
            &["wasmos:runtime/core"],
            10,
        ),
        provider(
            "adapter-high",
            &["wasm:mvp"],
            &["wasm:simd"],
            &["wasmos:runtime/core"],
            100,
        ),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "adapter-high");
}

/// All else equal — same eligible set, same enhanced-by score, same
/// priority — the alphabetically first `name` wins. This is the
/// deterministic-fallback clause of ADR Decided #4.
#[test]
fn alphabetic_tiebreak() {
    let cs = caps(&["wasm:mvp"]);
    // Deliberately register them in reverse-alphabetic order so the
    // sort isn't a no-op on input order.
    let providers = vec![
        provider("zeta", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        provider("alpha", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        provider("mango", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "alpha");
}

/// `preferred[interface]` beats the alphabetic default when the
/// preferred name is in the surviving set. ADR Decided #4.
#[test]
fn preferred_override_wins_over_alphabetic() {
    let cs = caps(&["wasm:mvp"]);
    let providers = vec![
        provider("alpha", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        provider("zeta", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
    ];
    let mut preferred = HashMap::new();
    preferred.insert("wasmos:runtime/core".to_string(), "zeta".to_string());
    let cfg = ResolveConfig { preferred };
    let resolved = resolve(&cs, &providers, &cfg).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "zeta");
}

/// If `preferred` names a provider that did NOT survive requirement /
/// score / priority filtering, alphabetic still breaks the tie
/// deterministically. (Second half of ADR Decided #4.)
#[test]
fn preferred_ignored_when_not_in_survivors() {
    let cs = caps(&["wasm:mvp"]);
    let providers = vec![
        provider("alpha", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        provider("zeta", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
    ];
    let mut preferred = HashMap::new();
    preferred.insert(
        "wasmos:runtime/core".to_string(),
        // this provider isn't even declared, so it can't survive
        "nonexistent".to_string(),
    );
    let cfg = ResolveConfig { preferred };
    let resolved = resolve(&cs, &providers, &cfg).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "alpha");
}

/// Zero-candidate case — every provider of an interface has an unmet
/// requirement, so NoCandidate fires with the tried set filled in.
/// Per ADR hard rule #8 this is a build/boot-time failure.
#[test]
fn no_candidate_returns_error_with_tried_list() {
    let cs = caps(&["wasm:mvp"]);
    let providers = vec![
        provider(
            "adapter-a",
            &["wasm:mvp", "wasm:gc"],
            &[],
            &["wasmos:runtime/core"],
            100,
        ),
        provider(
            "adapter-b",
            &["wasm:mvp", "wasm:threads"],
            &[],
            &["wasmos:runtime/core"],
            100,
        ),
    ];
    let err = resolve(&cs, &providers, &config()).expect_err("should fail");
    match err {
        ResolveError::NoCandidate { interface, tried } => {
            assert_eq!(interface, "wasmos:runtime/core");
            assert_eq!(tried, vec!["adapter-a".to_string(), "adapter-b".to_string()]);
        }
        other => panic!("expected NoCandidate, got {:?}", other),
    }
}

/// A provider whose `requires` includes a capability that is present
/// but marked `available: false` must be filtered out (not errored) —
/// this pins down the "MissingCapabilityForRequires should be
/// filtered, not errored" rule from the slice brief.
#[test]
fn unavailable_capability_filters_not_errors() {
    let mut cs = caps(&["wasm:mvp"]);
    // Also insert wasm:gc as a known-but-unavailable capability.
    cs.entries.push(CapabilityEntry {
        name: "wasm:gc".to_string(),
        native: false,
        available: false,
        provider: None,
    });
    let providers = vec![
        provider("adapter-a", &["wasm:mvp"], &[], &["wasmos:runtime/core"], 100),
        provider(
            "adapter-b",
            &["wasm:mvp", "wasm:gc"],
            &[],
            &["wasmos:runtime/core"],
            200,
        ),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    assert_eq!(resolved.bindings[0].provider, "adapter-a");
}

/// Multi-interface resolution: one provider covers two interfaces,
/// another covers just one. Output is deterministic and alphabetic on
/// interface.
#[test]
fn multi_interface_resolution_is_alphabetic() {
    let cs = caps(&["wasm:mvp"]);
    let providers = vec![
        provider(
            "adapter-wasmtime",
            &["wasm:mvp"],
            &[],
            &[
                "wasmos:runtime/core",
                "wasmos:runtime/component-model",
                "wasmos:runtime/info",
            ],
            100,
        ),
        provider(
            "adapter-wamr",
            &["wasm:mvp"],
            &[],
            &["wasmos:runtime/core"],
            10,
        ),
    ];
    let resolved = resolve(&cs, &providers, &config()).expect("should resolve");
    // Alphabetic on interface name.
    let interfaces: Vec<&str> = resolved
        .bindings
        .iter()
        .map(|b| b.interface.as_str())
        .collect();
    assert_eq!(
        interfaces,
        vec![
            "wasmos:runtime/component-model",
            "wasmos:runtime/core",
            "wasmos:runtime/info",
        ]
    );
    // Higher priority wins the /core tie between wasmtime and wamr.
    for b in &resolved.bindings {
        assert_eq!(b.provider, "adapter-wasmtime");
    }
}
