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

use wit_js_bindgen::{transpile_component, wiring_reverse_lookup_for_test};

// Two fixture homes:
//   * `fixture()` / `bytes()` / `resolve()` read the baseline PR 2e
//     fixtures from `tests/fixtures/wasm/`, shared with the transpile
//     tests.
//   * `fixture_rl()` / `bytes_rl()` / `resolve_rl()` read the Gap A-F
//     reverse-lookup-only fixtures from `tests/fixtures/reverse_lookup/`
//     (Task #11 stream). Keeping the two subdirs distinct keeps blame
//     history clean and lets the reverse-lookup fixture set grow as a
//     first-class home for future gaps without touching the shared
//     transpile fixture set.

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

#[allow(dead_code)]
fn fixture_rl(name: &str) -> PathBuf {
    let manifest = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest)
        .join("tests/fixtures/reverse_lookup")
        .join(name)
}

#[allow(dead_code)]
fn bytes_rl(name: &str) -> Vec<u8> {
    let path = fixture_rl(name);
    fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[allow(dead_code)]
fn resolve_rl(
    fixture_name: &str,
    comp_path: &[u32],
    ci: u32,
    imp_mod: &str,
    imp_field: &str,
) -> Vec<(String, String)> {
    let b = bytes_rl(fixture_name);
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

// ─── walk-correctness #3: multi-activation fixtures ────────────

#[test]
#[allow(non_snake_case)] // A0 label matches the fixture filename; keep it grep-able
fn multi_inst_core_A0_disambiguates_per_local_ci() {
    // A0-multi-inst-core.wasm: single core module `$app` instantiated
    // twice at root with two different env-bags, each backing a
    // different top-level freestanding import (`log-a`, `log-b`).
    // Per-`local_ci_idx` keying already disambiguates the reverse
    // walk today — this is the baseline of the multi-activation
    // family, verifying that core-side multiplicity works unchanged
    // under the widened set semantics.
    //
    // Core-instance layout (extract_wiring order):
    //   * ci 0 = $env_a_i (FromExports of $log_a_c)
    //   * ci 1 = $env_b_i (FromExports of $log_b_c)
    //   * ci 2 = $app_a_i (Instantiate $app with env=$env_a_i)
    //   * ci 3 = $app_b_i (Instantiate $app with env=$env_b_i)
    let got_a = resolve("A0-multi-inst-core.wasm", &[], 2, "env", "log");
    assert_eq!(
        got_a,
        vec![("$root".to_string(), "log-a".to_string())],
        "app_a's env.log must resolve to log-a only",
    );
    let got_b = resolve("A0-multi-inst-core.wasm", &[], 3, "env", "log");
    assert_eq!(
        got_b,
        vec![("$root".to_string(), "log-b".to_string())],
        "app_b's env.log must resolve to log-b only",
    );
}

#[test]
#[allow(non_snake_case)] // A1 label matches the fixture filename; keep it grep-able
fn multi_inst_nested_A1_returns_union() {
    // A1-multi-inst-nested.wasm: SAME nested component `$inner`
    // instantiated twice at root with different instance-typed args
    // (`local:demo/log-sync` and `local:demo/log-async`). Two
    // `ComponentInstance::Instantiate` records at root, both with
    // nested_path == [0], different arg bags.
    //
    // Nested scope [0] core-instance layout:
    //   * ci 0 = $host_i (FromExports containing canon-lower of host.log)
    //   * ci 1 = $m_i (Instantiate $m with host=$host_i)
    //
    // Pre-Step-4 the reverse walk returns ONE candidate (the first
    // activation). Post-Step-4 it returns the UNION, BTreeSet-sorted.
    // BTreeSet on (String, String) sorts by (ns, then fn) lex-code-
    // point ordering: `local:demo/log-async` < `local:demo/log-sync`.
    let got = resolve(
        "A1-multi-inst-nested.wasm",
        &[0],
        1,
        "host",
        "log",
    );
    assert_eq!(
        got,
        vec![
            ("local:demo/log-async".to_string(), "log".to_string()),
            ("local:demo/log-sync".to_string(), "log".to_string()),
        ],
        "A1 must union both activations' outer-arg WIT terminals",
    );
}

#[test]
#[allow(non_snake_case)] // A2 label matches the fixture filename; keep it grep-able
fn multi_inst_nested_A2_returns_union_including_async() {
    // A2-multi-inst-nested-async.wasm: same structural shape as A1
    // but the second activation's `host` arg is the freestanding
    // root-level import `log-async` (wrapped into a component-
    // instance-from-exports). One activation reaches an interface
    // terminal, the other a freestanding-at-root terminal —
    // proves the union crosses BOTH walker terminals
    // (`CompInstanceProv::Import` for the iface path and
    // `CompInstanceProv::FromExports` -> `CompFuncProv::Import`
    // for the freestanding-at-root path).
    //
    // BTreeSet sort: `$root` < `local:demo/log-sync` (ASCII `$` = 0x24
    // sorts before `l` = 0x6c).
    let got = resolve(
        "A2-multi-inst-nested-async.wasm",
        &[0],
        1,
        "host",
        "log",
    );
    assert_eq!(
        got,
        vec![
            ("$root".to_string(), "log-async".to_string()),
            ("local:demo/log-sync".to_string(), "log".to_string()),
        ],
        "A2 must union sync-iface + async-freestanding activations",
    );
}

// ─── Task #11 Gap A — jco `$root` wire fixture (positive) ──────

#[test]
fn root_wire_shape_86_hits() {
    // `86-jco-root-shape.wasm`: literal `$root` at the core-module
    // wire mod-name AND at the enclosing Instantiate arg-name.
    // First fixture to prove the walker's step-1 strict compare
    // (args[i].name == imp_mod) matches for jco's `$root`
    // convention, not only the hand-authored `env` convention.
    // Core-instance layout:
    //   * ci 0 = $root_i (FromExports of $double_c)
    //   * ci 1 = $app_i  (Instantiate $app with $root=$root_i)
    let got = resolve_rl("86-jco-root-shape.wasm", &[], 1, "$root", "double");
    assert_eq!(
        got,
        vec![("$root".to_string(), "double".to_string())],
        "literal $root wire mod-name must walk to the freestanding \
         WIT `double` import at the $root terminal",
    );
}

#[test]
fn root_wire_shape_86_unknown_field_misses() {
    // Sanity: same fixture, unknown wire field name — no key was
    // ever inserted for the (`$root`, `nonexistent`) pair, so the
    // reverse walk returns an empty Vec cleanly.
    let got = resolve_rl("86-jco-root-shape.wasm", &[], 1, "$root", "nonexistent");
    assert!(got.is_empty(), "got {got:?}");
}

// ─── Task #11 Gap B — plain iface func on iface-literal wire ────

#[test]
fn iface_plain_func_83_hits() {
    // `83-iface-plain-func.wasm`: interface-literal wire
    // (`local:demo/calc`, `double`) reaching a plain
    // (non-method, non-resource) iface func. Guards against a
    // regression where the Instance-typed-export scan only matches
    // [method]-prefixed names.
    // Core-instance layout (wit-component emitted):
    //   * ci 0 = $local:demo/calc (FromExports of canon-lower)
    //   * ci 1 = $main            (Instantiate $main with iface bag)
    let got = resolve_rl(
        "83-iface-plain-func.wasm",
        &[],
        1,
        "local:demo/calc",
        "double",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/calc".to_string(),
            "double".to_string(),
        )],
        "plain iface func on interface-literal wire must resolve \
         to (`local:demo/calc`, `double`)",
    );
}

#[test]
fn iface_plain_func_83_unknown_field_misses() {
    let got = resolve_rl(
        "83-iface-plain-func.wasm",
        &[],
        1,
        "local:demo/calc",
        "nonexistent",
    );
    assert!(got.is_empty(), "got {got:?}");
}

// ─── Task #11 Gap C — resource constructor import on iface wire ─

#[test]
fn iface_resource_constructor_82b_hits() {
    // `82b-constructor-import.wasm`: interface-literal wire whose
    // core module imports [constructor]session. Guards against a
    // silent-None regression that would exclude constructors from
    // PR 3's Asyncify allow-list.
    let got = resolve_rl(
        "82b-constructor-import.wasm",
        &[],
        1,
        "local:demo/counter",
        "[constructor]session",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/counter".to_string(),
            "[constructor]session".to_string(),
        )],
        "resource constructor must resolve via the Instance-typed-\
         export scan on the iface-literal wire",
    );
}

#[test]
fn iface_resource_constructor_method_82b_hits() {
    // Sibling [method]session.get still resolves — confirms the
    // constructor's addition did not shadow the existing method
    // walk path.
    let got = resolve_rl(
        "82b-constructor-import.wasm",
        &[],
        1,
        "local:demo/counter",
        "[method]session.get",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/counter".to_string(),
            "[method]session.get".to_string(),
        )],
    );
}

#[test]
fn iface_resource_drop_82b_misses() {
    // [resource-drop]session is a canon intrinsic (`canon
    // resource.drop`), not a WIT-declared function — must still
    // return an empty Vec so PR 3's async-imports matcher does not
    // accidentally asyncify a synchronous drop.
    let got = resolve_rl(
        "82b-constructor-import.wasm",
        &[],
        1,
        "local:demo/counter",
        "[resource-drop]session",
    );
    assert!(
        got.is_empty(),
        "canon resource.drop must not resolve to a WIT function \
         (got {got:?})",
    );
}

// ─── Task #11 Gap D — resource static import on iface wire ──────

#[test]
fn iface_resource_static_84_hits() {
    // `84-static-import.wasm`: interface-literal wire whose core
    // module imports [static]session.make-default. Static-method
    // mangling is a distinct canonical-ABI form from
    // method/constructor — the Instance-typed-export scan must
    // traverse it identically.
    let got = resolve_rl(
        "84-static-import.wasm",
        &[],
        1,
        "local:demo/registry",
        "[static]session.make-default",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/registry".to_string(),
            "[static]session.make-default".to_string(),
        )],
        "resource static must resolve on the iface-literal wire — \
         same code path as Gap C's constructor",
    );
}

#[test]
fn iface_resource_static_84_method_still_hits() {
    // Sibling [method]session.get-id still resolves — proves the
    // static's addition did not shadow the method walk path.
    let got = resolve_rl(
        "84-static-import.wasm",
        &[],
        1,
        "local:demo/registry",
        "[method]session.get-id",
    );
    assert_eq!(
        got,
        vec![(
            "local:demo/registry".to_string(),
            "[method]session.get-id".to_string(),
        )],
    );
}

// ─── Task #11 Gap E — nested walk-out to top-level WIT import ───

#[test]
fn nested_import_passthrough_95_hits() {
    // `95-nested-import-passthrough.wasm`: root has a freestanding
    // WIT import "log"; nested component $inner re-declares the same
    // import. Inside $inner, "log" is canon-lowered into ci 0
    // ($env_i, FromExports) and core module $app (ci 1 = $app_i)
    // imports env.log. Root instantiates $inner with "log" bound to
    // the root import.
    //
    // Reverse walk at inner scope [0], ci 1, ("env", "log"):
    //   step 1: match env→$env_i via Instantiate args → CI 0.
    //   step 2: FromExports bag exports "log" as core func $log_c
    //           → CompFuncProv::Import at INNER scope with name "log".
    //   step 3: Import arm → find_activating_instantiate lands on the
    //           outer Instantiate's arg `log` → recurse at outer scope
    //           → CompFuncProv::Import at ROOT → Some(("$root", "log")).
    //
    // Highest-signal gap: this is the exact walk shape PR 3's
    // Asyncify allow-list will run against real jco output with
    // nested-component adopts.
    let got = resolve_rl(
        "95-nested-import-passthrough.wasm",
        &[0],
        1,
        "env",
        "log",
    );
    assert_eq!(
        got,
        vec![("$root".to_string(), "log".to_string())],
        "nested-scope env.log must walk out through the outer \
         Instantiate arg to the top-level WIT freestanding import",
    );
}

#[test]
fn nested_import_passthrough_95_root_scope_missing() {
    // At the root scope no core module exists (the inner scope
    // owns $app); the wiring map holds no entry keyed on root, so
    // the reverse walk returns an empty Vec.
    let got = resolve_rl(
        "95-nested-import-passthrough.wasm",
        &[],
        0,
        "env",
        "log",
    );
    assert!(got.is_empty(), "got {got:?}");
}

// ─── Task #11 Gap F — dup (mod, field) at two core instances ────

#[test]
fn dup_key_two_ci_disambiguates_87() {
    // `87-dup-key-two-ci.wasm`: same core module $mod instantiated
    // twice at root, each Instantiate's env arg wired to a
    // DIFFERENT canon-lower FromExports bag ($env_a → op-a,
    // $env_b → op-b). Both instantiates import the same wire pair
    // (env, foo) — a keying bug that dropped local_ci_idx would
    // collapse both answers into one, or shadow the second by the
    // first.
    //
    // Core-instance layout (extract_wiring order):
    //   * ci 0 = $env_a (FromExports of $a_c)
    //   * ci 1 = $env_b (FromExports of $b_c)
    //   * ci 2 = $m_a   (Instantiate $mod with env=$env_a)
    //   * ci 3 = $m_b   (Instantiate $mod with env=$env_b)
    let a = resolve_rl("87-dup-key-two-ci.wasm", &[], 2, "env", "foo");
    assert_eq!(
        a,
        vec![("$root".to_string(), "op-a".to_string())],
        "ci 2's env.foo must trace through env_a's canon-lower to op-a",
    );
    let b = resolve_rl("87-dup-key-two-ci.wasm", &[], 3, "env", "foo");
    assert_eq!(
        b,
        vec![("$root".to_string(), "op-b".to_string())],
        "ci 3's env.foo must trace through env_b's canon-lower to op-b \
         — proves keying on local_ci_idx",
    );
}

// ─── walk-correctness #3 Step 11: forward-walk fail-loud guard ──

#[test]
fn forward_walk_bails_on_multi_activation() {
    // Driving `transpile_component` on A1 (or A2) must fail loud
    // rather than silently mis-wire the first activation: the
    // forward walk hits the singular `find_activating_instantiate`
    // helper (via `resolve_nested_func_import` and friends), which
    // Step 3 taught to bail when `activations_of[nested_scope].len()
    // != 1`. The reverse walk uses the plural helper and continues
    // to work — the guard is scoped to the forward path only.
    let bytes = bytes("A1-multi-inst-nested.wasm");
    let err = transpile_component(&bytes).expect_err(
        "expected transpile of A1 to bail on the multi-activation \
         forward-walk guard",
    );
    let msg = format!("{err:#}");
    assert!(
        msg.contains("has 2 activations") && msg.contains("forward walk cannot"),
        "expected the multi-activation diagnostic in the error chain, got:\n{msg}"
    );
}
