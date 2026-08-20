//! Integration tests for `Wiring::resolve_core_import_to_wit`
//! (Option E Phase B, PR 2 — reverse core-import → WIT lookup).
//!
//! Coverage of the three wire-shape families the design calls out
//! (`docs/design-async-phase-b.md` §Allow-list derivation):
//!
//!   * **jco / wit-component interface-literal shape** —
//!     `(<pkg>:<name>/<iface>[@ver], <wit-fn>)` on the wire.
//!     Exercised by `82-imported-resource.wasm`.
//!   * **Hand-authored `env`-shape** — arbitrary `(env, <name>)` on
//!     the wire, canon-lowered from a top-level freestanding WIT
//!     import. Exercised by `81-host-imported.wasm` and
//!     `99-jspi-async-import.wasm`. The wire field name may differ
//!     from the WIT name (`env.log` → WIT `log-i32`) — the reverse
//!     walk must chase the canon-lower back to the freestanding
//!     import declaration rather than string-match.
//!   * **Composed multi-hop (wac-plug)** — a nested-scope core
//!     module imports through an interface literal that is
//!     satisfied by another nested component's canon-lift, with no
//!     top-level WIT ancestry. The reverse walk terminates at a
//!     `CompFuncProv::Lift` and correctly returns `None`.
//!     Exercised by `91-wac-plug.wasm`.
//!
//! Plus negative cases:
//!
//!   * peer core-module alias (`80-two-modules.wasm`);
//!   * canon `resource.drop/new/rep` intrinsics
//!     (`82-imported-resource.wasm`, `92-inline-resource.wasm`);
//!   * unknown-module / unknown-field / out-of-range core-instance
//!     / unknown-scope lookups (all return an empty `Vec`, no panics).
//!
//! **Walk-correctness #3 — set semantics.** The public
//! `wiring_reverse_lookup_for_test` shim now returns
//! `Vec<(String, String)>` (sorted, deduped, empty = no top-level
//! WIT ancestry). Single-activation fixtures below all produce a
//! one-element `Vec`; multi-activation fixtures (A1/A2 in Step 8+)
//! produce the union of every candidate WIT surface the wire
//! reaches. The tests here retain their single-element expectations
//! by construction — every fixture in `tests/fixtures/wasm/8*` and
//! `9*` is authored with exactly one activation per nested scope.
//!
//! **jco `$root` wire-name coverage.** No fixture under
//! `tests/fixtures/wasm/` writes `"$root"` as its own core-module
//! import module-name — jco's `$root` convention only shows up in
//! real `.adopt.wasm` fixtures (opt-in). Because the reverse walker
//! is `imp_mod`-string-agnostic (it uses `imp_mod` only to key the
//! enclosing Instantiate's arg by name), the *behaviour* under a
//! `$root` wire is exercised by the `env`-shape tests below: both
//! resolve to `("$root", <wit-name>)` at the freestanding-import
//! terminal regardless of the wire-side `imp_mod` string. A future
//! opt-in adopt-fixture test can add literal `$root`-wire coverage
//! without changes to the walker.

use std::fs;
use std::path::PathBuf;

use wit_js_bindgen::wiring_reverse_lookup_for_test;

fn fixture(name: &str) -> PathBuf {
    let manifest = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest).join("tests/fixtures/wasm").join(name)
}

fn bytes(name: &str) -> Vec<u8> {
    let path = fixture(name);
    fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn resolve(
    fixture_name: &str,
    comp_path: &[u32],
    ci: u32,
    imp_mod: &str,
    imp_field: &str,
) -> Vec<(String, String)> {
    let b = bytes(fixture_name);
    wiring_reverse_lookup_for_test(&b, comp_path, ci, imp_mod, imp_field)
        .unwrap_or_else(|e| panic!("reverse lookup on {fixture_name}: {e:#}"))
}

// ─── hand-authored `env`-shape → `$root` terminal ───────────────

#[test]
fn env_freestanding_81_hits() {
    // `81-host-imported.wasm`: canon-lowered world-freestanding
    // import `log-i32` reaches the core module as
    // `(import "env" "log")`. The wire field ("log") differs from
    // the WIT name ("log-i32") — the reverse walk must chase the
    // canon-lower back to the freestanding import declaration, not
    // string-match on the field.
    let got = resolve("81-host-imported.wasm", &[], 1, "env", "log");
    assert_eq!(
        got,
        vec![("$root".to_string(), "log-i32".to_string())],
        "env.log should resolve to freestanding log-i32"
    );
}

#[test]
fn env_freestanding_jspi_99_hits() {
    // `99-jspi-async-import.wasm` — the design's canonical
    // async-imports fixture (§2.4). Wire `env.async-double` →
    // freestanding WIT `async-double`.
    let got = resolve(
        "99-jspi-async-import.wasm",
        &[],
        1,
        "env",
        "async-double",
    );
    assert_eq!(
        got,
        vec![("$root".to_string(), "async-double".to_string())],
    );
}

// ─── jco interface-literal shape → iface-ns terminal ─────────────

#[test]
fn iface_literal_method_82_hits() {
    // `82-imported-resource.wasm` is wit-component-emitted; the
    // core module's import module-name is the WIT interface literal
    // and the field is the WIT function name (jco `[method]X.Y`
    // convention).
    let got = resolve(
        "82-imported-resource.wasm",
        &[],
        1,
        "local:demo/counter",
        "[method]session.increment",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/counter".to_string(),
            "[method]session.increment".to_string(),
        )],
    );
}

#[test]
fn iface_literal_resource_drop_82_misses() {
    // Canon `resource.drop` is a canonical-ABI intrinsic, not a
    // WIT-declared function. Reverse lookup must return an empty
    // Vec so the PR 3 async-imports matcher does not accidentally
    // asyncify a synchronous drop.
    let got = resolve(
        "82-imported-resource.wasm",
        &[],
        1,
        "local:demo/counter",
        "[resource-drop]session",
    );
    assert!(
        got.is_empty(),
        "canon resource.drop must not resolve to a WIT function (got {got:?})",
    );
}

// ─── composed multi-hop (wac-plug) → None ────────────────────────

#[test]
fn composed_wac_plug_internal_91_misses() {
    // `91-wac-plug.wasm` composes plug + socket into a self-
    // contained root with **zero top-level WIT imports**. The
    // socket's core module imports `local:sock/iface-a.do-add`,
    // but the reverse walk chases through the outer-scope aliased
    // Instance, into the plug scope's shim export, and terminates
    // at a `CompFuncProv::Lift` (guest-lifted func) — no top-level
    // WIT ancestry, so the returned Vec is empty.
    //
    // The socket is nested-component ordinal 1 at root, its `$main`
    // core module is core-instance 1 in that scope.
    let got = resolve(
        "91-wac-plug.wasm",
        &[1],
        1,
        "local:sock/iface-a",
        "do-add",
    );
    assert!(
        got.is_empty(),
        "composed internal boundary should return empty Vec \
         (no top-level WIT surface) — got {got:?}",
    );
}

// ─── negatives ────────────────────────────────────────────────

#[test]
fn two_modules_peer_alias_80_misses() {
    // `80-two-modules.wasm`: `$app` imports `env.add` where `env`
    // is `$lib`'s **real** exports (a peer core-module Instantiate,
    // not a canon-lowered FromExports bag). No WIT ancestry.
    let got = resolve("80-two-modules.wasm", &[], 1, "env", "add");
    assert!(got.is_empty(), "peer-module alias must return empty Vec (got {got:?})");
}

#[test]
fn inline_resource_intrinsics_92_all_miss() {
    // `92-inline-resource.wasm`: all four `env.*` imports resolve
    // to canon intrinsics or peer-module aliases —
    //   env.make → alias of $lib's `rep` export (peer core-module
    //             Instantiate → None per step 2);
    //   env.new  → canon `resource.new`  → None per step 3;
    //   env.rep  → canon `resource.rep`  → None per step 3;
    //   env.drop → canon `resource.drop` → None per step 3.
    // None have any WIT-space ancestry.
    for field in ["make", "new", "rep", "drop"] {
        let got = resolve("92-inline-resource.wasm", &[], 2, "env", field);
        assert!(
            got.is_empty(),
            "env.{field} must not resolve to a WIT function (got {got:?})",
        );
    }
}

#[test]
fn unknown_import_module_81_misses() {
    // A wire imp_mod that no Instantiate arg names — hashmap
    // lookup returns an empty Vec, not a panic.
    let got = resolve(
        "81-host-imported.wasm",
        &[],
        1,
        "nonexistent",
        "log",
    );
    assert!(got.is_empty(), "got {got:?}");
}

#[test]
fn unknown_import_field_81_misses() {
    // A known module but an unknown field name.
    let got = resolve(
        "81-host-imported.wasm",
        &[],
        1,
        "env",
        "nonexistent",
    );
    assert!(got.is_empty(), "got {got:?}");
}

#[test]
fn out_of_range_core_instance_81_returns_none() {
    // A CI index the wiring doesn't have. The map lookup returns
    // an empty Vec cleanly; no key was ever inserted for the
    // out-of-range CI, so no walk was attempted.
    let got = resolve("81-host-imported.wasm", &[], 99, "env", "log");
    assert!(got.is_empty(), "got {got:?}");
}

#[test]
fn unknown_scope_81_returns_none() {
    // A scope path that doesn't exist in the wiring — again the
    // map is empty for that key, so the Vec is empty.
    let got = resolve("81-host-imported.wasm", &[99], 1, "env", "log");
    assert!(got.is_empty(), "got {got:?}");
}
