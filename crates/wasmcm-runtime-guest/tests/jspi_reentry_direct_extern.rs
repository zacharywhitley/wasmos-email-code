//! ADR-017 TRAMPOLINE-INLINE — Wall-27 leaf-invariant + byte-identity
//! stress harness for the raw-extern fast path.
//!
//! # What this test checks
//!
//! ADR-017's central safety commitment is that `host_callback_dispatch`
//! remains a *leaf* function under both the fallback (shim) path and
//! the `trampoline-inline` fast path — i.e. it never directly or
//! transitively touches `with_state`, `GLOBAL.inner`, or any function
//! that does. On the fallback path this holds because the body only
//! calls `dispatch_alloc`, `dispatch_free`, and the raw
//! `h::wasmcm_host_call` wrapper (which itself routes into
//! wit-bindings ⇒ JSPI extern with no re-entrant borrow). On the fast
//! path the ONLY change is which extern name the body invokes:
//! `h::wasmcm_host_call_v2` in place of `h::wasmcm_host_call`, both
//! sharing the identical 7-arg C-ABI signature. Everything upstream
//! and downstream of the extern call is line-for-line the same source.
//!
//! **Wall-27 re-entry safety is preserved by construction** — the
//! guest never grabs a `with_state` borrow across the extern, so a
//! JSPI suspension inside the direct-extern's `Suspending` wrapper can
//! resume through a re-entrant `wasmcm_call_export_v2` on the same
//! `RuntimeInstance` without a `RefCell` double-borrow trap. The same
//! guarantee the shim path has today.
//!
//! # Why not a Node harness here?
//!
//! The ADR describes a Node-driven wire-level JSPI stress test that
//! instantiates the runtime-guest wasm with the fast path bound, fires
//! two overlapping `wasmcm_call_export_v2` invocations, and asserts no
//! trap. That harness lives naturally next to the JSPI-using cognition
//! driver (`cognition/web/test/adopt-*.test.mjs`) — not next to a
//! Rust crate that cannot easily spin up Node + `--experimental-wasm-jspi`.
//! When the cognition-side landing (see `perf-mitigation-plan.md`) enables
//! `trampoline-inline` in the vendored runtime-guest binary, the
//! existing adopt-tvm-webgpu / adopt-wasi-nn-tvm-webgpu tests exercise
//! the JSPI re-entry corner via the ORT / TVM adopt pipelines, which
//! DO re-enter through the host-callback path under load.
//!
//! # What this file DOES
//!
//! 1. Compile-time verification: the fast path is unreachable when
//!    the feature is off, present when on. Guarded via `cfg` gates.
//! 2. Source-level audit: greps `exports/sandwich.rs::host_callback_dispatch`
//!    body for any `with_state`, `GLOBAL`, or `borrow`/`borrow_mut`
//!    reference. Any hit fails the test — the leaf invariant would
//!    have been broken by a refactor. This is the mechanical check
//!    called out in ADR-017 §Consequences (Negative).
//! 3. Wire signature identity: both extern declarations (fallback and
//!    fast-path) MUST have byte-identical 7-arg u32 signatures. This
//!    is what makes the source-level swap byte-transparent.

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_source(rel: &str) -> String {
    let path = crate_root().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// The full body of `host_callback_dispatch` in exports/sandwich.rs must NOT
/// mention any of the following symbols. This is the mechanical check
/// ADR-017 §Consequences (Negative) calls out as needing enforcement.
const LEAF_INVARIANT_FORBIDDEN: &[&str] = &[
    "with_state",
    "GLOBAL",
    ".borrow(",
    ".borrow_mut(",
    "try_borrow",
];

fn extract_fn_body<'a>(src: &'a str, fn_signature: &str) -> &'a str {
    let start = src
        .find(fn_signature)
        .unwrap_or_else(|| panic!("could not find `{fn_signature}` in source"));
    // Find the opening brace after the signature line.
    let after_sig = &src[start..];
    let brace_off = after_sig
        .find('{')
        .expect("function signature followed by no `{`");
    let body_start = start + brace_off;
    // Walk balanced braces to find the matching close.
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut i = body_start;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &src[body_start..=i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unbalanced braces looking for end of `{fn_signature}` body");
}

/// Strip `//` line comments from a Rust source block. The Wall-27
/// audit is about actual code references, and the fast-path body
/// legitimately *mentions* the forbidden identifiers in its inline
/// documentation ("must not touch `with_state`..."). Line comments
/// never execute; strip them before scanning.
fn strip_line_comments(src: &str) -> String {
    src.lines()
        .map(|line| match line.find("//") {
            Some(idx) => &line[..idx],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn host_callback_dispatch_stays_leaf() {
    let exports = read_source("src/exports/sandwich.rs");
    let body = extract_fn_body(&exports, "fn host_callback_dispatch(");
    let code_only = strip_line_comments(body);
    for forbidden in LEAF_INVARIANT_FORBIDDEN {
        assert!(
            !code_only.contains(forbidden),
            "ADR-017 Wall-27 leaf invariant broken: `host_callback_dispatch` body \
             contains `{forbidden}` — see \
             docs/decisions/ADR-017-trampoline-inline-per-import-seam.md \
             §\"Wall-27 JSPI re-entry safety\". A refactor is landing that \
             would let a JSPI-suspended re-entrant `wasmcm_call_export_v2` \
             double-borrow the RefCell and trap.",
        );
    }
}

/// Normalise a Rust source region: collapse all whitespace runs to a
/// single space and drop leading/trailing whitespace on each line.
/// Lets us compare param lists across contexts where indentation
/// legitimately differs (an `extern` block indents its items an extra
/// level, macro-generated stubs use a fixed indent, an `impl` fn is
/// at method depth).
fn normalize_ws(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn fast_and_fallback_externs_share_signature() {
    let host_imports = read_source("src/host_imports.rs");
    let normalized = normalize_ws(&host_imports);

    // The canonical 7-arg u32 signature. Both `wasmcm_host_call`
    // (fallback wrapper + stub) and `wasmcm_host_call_v2` (fast-path
    // extern + stub) must speak this shape — that's what makes the
    // swap in `host_callback_dispatch` byte-transparent.
    let sig = normalize_ws(
        "provider_handle: u32,
         func_idx: u32,
         args_frame_ptr: u32,
         args_frame_len: u32,
         out_results_ptr: u32,
         out_results_len_ptr: u32,
         out_err_ptr: u32,
         ) -> u32",
    );

    let occurrences = normalized.matches(&sig).count();
    // Expect: fallback wrapper impl, fallback stub, fast-path extern,
    // fast-path stub. 4 total.
    assert_eq!(
        occurrences, 4,
        "expected 4 occurrences of the shared 7-arg u32 signature \
         (fallback wrapper impl, fallback stub, fast-path extern, \
         fast-path stub); found {occurrences}. If the signature drifted, \
         both externs must move in lockstep — the `host_callback_dispatch` \
         fast-path swap is only byte-transparent when the wire shape is \
         identical."
    );
}

#[test]
fn fast_path_gated_by_trampoline_inline_feature() {
    let host_imports = read_source("src/host_imports.rs");
    // The extern block must be behind the feature gate. If a refactor
    // ever drops the gate, adopters that do NOT bind the extern would
    // fail link at instantiate time even though they never opted in.
    let gate_marker = "#[cfg(feature = \"trampoline-inline\")]\n    #[link(wasm_import_module = \"env\")]\n    unsafe extern \"C\" {\n        pub fn wasmcm_host_call_v2(";
    assert!(
        host_imports.contains(gate_marker),
        "the `wasmcm_host_call_v2` raw extern must remain behind \
         `#[cfg(feature = \"trampoline-inline\")]` — see ADR-017 \
         §\"Backward compatibility\". Without the gate, adopters that \
         never bound the extern get a link-time failure at instantiate \
         time."
    );
}

#[test]
fn fast_path_wired_into_host_callback_dispatch() {
    // Sanity: the ADR-017 fast path must actually be wired into the
    // hot path, not just declared. If the extern is present but the
    // dispatch body never calls it, `--features trampoline-inline`
    // silently ships the fallback shim.
    let exports = read_source("src/exports/sandwich.rs");
    let body = extract_fn_body(&exports, "fn host_callback_dispatch(");
    assert!(
        body.contains("h::wasmcm_host_call_v2(")
            && body.contains("#[cfg(feature = \"trampoline-inline\")]"),
        "the fast-path extern `h::wasmcm_host_call_v2` must be called \
         from `host_callback_dispatch` behind the `trampoline-inline` \
         feature gate. See ADR-017 §Design."
    );
    assert!(
        body.contains("h::wasmcm_host_call(")
            && body.contains("#[cfg(not(feature = \"trampoline-inline\"))]"),
        "the fallback-path extern `h::wasmcm_host_call` must remain \
         reachable when `trampoline-inline` is off — the ADR ships the \
         fast path *alongside* the shim, not in place of it."
    );
}
