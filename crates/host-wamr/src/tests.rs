//! Unit tests for the pure-Rust state machines this crate keeps
//! process-global — the deferred native-symbol registration store, the
//! dispatch table, and the WAMR-form signature-string writer/parser.
//!
//! ## Serialization
//!
//! Every test in this file locks the crate-wide [`TEST_LOCK`] before
//! touching global state. The `deferred_natives::DEFERRED` mutex, the
//! `dispatch::TABLE` `RwLock`, and the shared signature grammar all
//! sit behind one process singleton, and cargo runs test functions in
//! parallel by default; a per-mod lock would let a test from one mod
//! interleave with a test from another and stomp on the shared store.
//!
//! ## Feature parity
//!
//! These tests are PURE RUST — they work in skeleton mode (default
//! features, no WAMR link) and under `--features wamr` alike. In WAMR
//! mode the drain additionally calls `wasm_runtime_register_natives`
//! through the FFI; the assertions here don't reach into WAMR (that
//! would need a live runtime), only into the state machine.

use super::*;

// Serializes every test in this crate that touches the process-global
// `deferred_natives::DEFERRED` store or the `dispatch::TABLE` HashMap.
// Both `deferred_natives_tests` and `dispatch_tests` mutate those
// stores; a per-mod lock would let a parallel test runner interleave
// a test from one mod with a test from the other and stomp on shared
// state. One crate-level lock avoids that.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// ---------------------------------------------------------------------------
// Unit tests — deferred native-symbol registration state machine.
// ---------------------------------------------------------------------------

mod deferred_natives_tests {
    use super::*;

    fn a_sig() -> NativeSignature {
        NativeSignature {
            params: vec![ValType::I32, ValType::I64],
            results: vec![ValType::I32],
        }
    }

    #[test]
    fn register_before_drain_stages_into_pending() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        assert_eq!(deferred_natives::pending_len(), 0);
        assert!(!deferred_natives::is_drained());

        deferred_natives::register("env", "foo", a_sig(), 42)
            .expect("register before drain must succeed");
        deferred_natives::register("env", "bar", a_sig(), 43)
            .expect("register before drain must succeed");

        assert_eq!(deferred_natives::pending_len(), 2);
        assert!(!deferred_natives::is_drained());
    }

    #[test]
    fn drain_flips_flag_and_clears_pending() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::register("env", "foo", a_sig(), 1).expect("register");
        assert_eq!(deferred_natives::pending_len(), 1);

        deferred_natives::drain_into_wamr();

        assert!(deferred_natives::is_drained());
        assert_eq!(deferred_natives::pending_len(), 0);
    }

    #[test]
    fn register_after_drain_returns_err_with_specific_message() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::drain_into_wamr();
        assert!(deferred_natives::is_drained());

        let err = deferred_natives::register("env", "foo", a_sig(), 1)
            .expect_err("register after drain must return Err");
        assert!(
            err.message.contains("must precede module load"),
            "expected 'must precede module load' in error, got: {}",
            err.message,
        );
    }

    #[test]
    fn drain_is_idempotent() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        deferred_natives::drain_into_wamr();
        deferred_natives::drain_into_wamr(); // must not panic
        assert!(deferred_natives::is_drained());
    }

    #[test]
    fn interior_nul_in_module_name_errors_without_touching_state() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        let err = deferred_natives::register("env\0bad", "foo", a_sig(), 1)
            .expect_err("interior NUL in module name must fail");
        assert!(
            err.message.contains("interior NUL"),
            "expected 'interior NUL' in error, got: {}",
            err.message,
        );
        // Bad-input rejection must not consume a pending slot.
        assert_eq!(deferred_natives::pending_len(), 0);
    }

    #[test]
    fn interior_nul_in_function_name_errors_without_touching_state() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        deferred_natives::reset_for_tests();

        let err = deferred_natives::register("env", "foo\0bad", a_sig(), 1)
            .expect_err("interior NUL in function name must fail");
        assert!(err.message.contains("interior NUL"));
        assert_eq!(deferred_natives::pending_len(), 0);
    }
}

// ---------------------------------------------------------------------------
// Unit tests — dispatch table state machine.
//
// Pure-Rust tests exercising the CallbackId → closure map plus the
// `native_symbol_register_with_dispatch` combined-registration surface.
// End-to-end trampoline invocation requires a live WAMR runtime instance
// hosting a wasm module that imports the registered symbol — see the
// `dispatch_trampoline.rs` integration test for the compile-time contract,
// and adapter-wamr's `websocket_sandwich_wamr` sandwich test for the
// higher-level runtime verification of the register path.
//
// Same TEST_LOCK story as `deferred_natives_tests` — the dispatch table
// is process-global; concurrent unit tests would stomp on each other
// without serialization.
// ---------------------------------------------------------------------------

mod dispatch_tests {
    use super::*;
    use std::sync::Arc;

    fn reset() {
        dispatch::clear_for_tests();
        deferred_natives::reset_for_tests();
    }

    fn a_sig_no_args_i32_ret() -> NativeSignature {
        NativeSignature {
            params: vec![],
            results: vec![ValType::I32],
        }
    }

    #[test]
    fn dispatch_install_and_get_round_trip() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        assert_eq!(dispatch::len(), 0);
        assert!(!dispatch::contains(7));

        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called_c = called.clone();
        dispatch_install(7, a_sig_no_args_i32_ret(), move |_args| {
            called_c.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![WamrValue::I32(42)])
        });

        assert_eq!(dispatch::len(), 1);
        assert!(dispatch::contains(7));

        // Round-trip the entry: retrieve, invoke, verify.
        let entry = dispatch::get(7).expect("entry should exist");
        assert_eq!(entry.signature.params.len(), 0);
        assert_eq!(entry.signature.results.len(), 1);
        let out = (entry.callback)(&[]).expect("closure ok");
        assert_eq!(out, vec![WamrValue::I32(42)]);
        assert!(called.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn dispatch_remove_drops_entry_and_reports_prior_presence() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        dispatch_install(1, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(0)]));
        assert!(dispatch::contains(1));

        assert!(dispatch_remove(1), "first remove reports presence");
        assert!(!dispatch::contains(1));
        assert!(!dispatch_remove(1), "second remove reports absence");
    }

    #[test]
    fn dispatch_install_replaces_existing_entry() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        dispatch_install(9, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(1)]));
        dispatch_install(9, a_sig_no_args_i32_ret(), |_| Ok(vec![WamrValue::I32(2)]));
        assert_eq!(dispatch::len(), 1);

        let entry = dispatch::get(9).unwrap();
        let out = (entry.callback)(&[]).unwrap();
        assert_eq!(out, vec![WamrValue::I32(2)], "later install wins");
    }

    #[test]
    fn register_with_dispatch_populates_both_stores() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        let rt = WamrRuntime { _private: () };
        native_symbol_register_with_dispatch(
            &rt,
            "env",
            "returns_seven",
            a_sig_no_args_i32_ret(),
            123,
            |_args| Ok(vec![WamrValue::I32(7)]),
        )
        .expect("register + install");

        assert_eq!(deferred_natives::pending_len(), 1, "symbol staged");
        assert!(dispatch::contains(123), "dispatch entry installed");

        let entry = dispatch::get(123).unwrap();
        let out = (entry.callback)(&[]).unwrap();
        assert_eq!(out, vec![WamrValue::I32(7)]);
    }

    #[test]
    fn register_with_dispatch_rolls_back_on_symbol_error() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset();

        // Force the deferred store past the drain checkpoint so the
        // symbol register step will fail.
        deferred_natives::drain_into_wamr();
        assert!(deferred_natives::is_drained());

        let rt = WamrRuntime { _private: () };
        let err = native_symbol_register_with_dispatch(
            &rt,
            "env",
            "too_late",
            a_sig_no_args_i32_ret(),
            77,
            |_| Ok(vec![WamrValue::I32(0)]),
        )
        .expect_err("after-drain register must fail");
        assert!(
            err.message.contains("must precede module load"),
            "unexpected error: {}",
            err.message,
        );

        // Rollback: the dispatch entry MUST NOT linger after the
        // register failure — a caller who retries with the same id
        // (unlikely, but possible in test cleanup) shouldn't hit
        // stale state.
        assert!(
            !dispatch::contains(77),
            "dispatch entry must be rolled back on register-symbol error",
        );
    }
}

// ---------------------------------------------------------------------------
// Unit tests — signature-string parser + writer round-trip for the extended
// sig codes (`*~` for Bytes, `$` for String). Pure-Rust; the writer +
// parser both live in `deferred_natives` and touch nothing WAMR-specific.
//
// The dispatch trampoline itself (which decodes the RAW-ABI u64 slot
// array using the parsed signature) needs a live WAMR interpreter to
// exercise — coverage for that path lives in adapter-wamr's higher-level
// sandwich tests once a caller with a non-empty signature exists. Here
// we assert the writer+parser contract so the moment a caller shows up,
// the sig they emit round-trips through this crate faithfully.
// ---------------------------------------------------------------------------

mod signature_tests {
    use super::*;

    fn params(v: Vec<ValType>) -> NativeSignature {
        NativeSignature {
            params: v,
            results: Vec::new(),
        }
    }
    fn params_ret(p: Vec<ValType>, r: ValType) -> NativeSignature {
        NativeSignature {
            params: p,
            results: vec![r],
        }
    }

    #[test]
    fn writer_emits_paired_star_tilde_and_dollar_codes() {
        // Bytes + String share the params slot; the writer must emit
        // `*~` (pair) and `$` (single) without any separator.
        let s = deferred_natives::signature_string(&params(vec![ValType::Bytes, ValType::String]))
            .expect("writer accepts Bytes/String in params");
        assert_eq!(s.to_str().unwrap(), "(*~$)");

        // Mixed primitives + extended codes stay grouped by param order.
        let s = deferred_natives::signature_string(&params_ret(
            vec![ValType::I32, ValType::Bytes, ValType::String, ValType::I64],
            ValType::I32,
        ))
        .expect("writer accepts mixed params");
        assert_eq!(s.to_str().unwrap(), "(i*~$I)i");
    }

    #[test]
    fn writer_rejects_bytes_or_string_in_result_slot() {
        // The dispatch surface returns primitives only — output buffers
        // are a caller-supplied convention. Writer must reject.
        let err =
            deferred_natives::signature_string(&params_ret(vec![], ValType::Bytes)).expect_err(
                "writer must reject Bytes in result slot",
            );
        assert!(
            err.message.contains("parameter-only"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::signature_string(&params_ret(vec![], ValType::String))
            .expect_err("writer must reject String in result slot");
        assert!(
            err.message.contains("parameter-only"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_round_trips_extended_signature_no_return() {
        // The classic exercise: (*~$) — one Bytes param followed by one
        // String param, no return. Establishes the parity between what
        // the writer emits and what the parser accepts.
        let sig = deferred_natives::parse_signature_string("(*~$)")
            .expect("parser accepts (*~$)");
        assert_eq!(sig.params, vec![ValType::Bytes, ValType::String]);
        assert!(sig.results.is_empty(), "no return type expected");
    }

    #[test]
    fn parser_round_trips_via_writer_for_mixed_signature() {
        // Belt-and-suspenders: writer emits, parser reads back the
        // SAME NativeSignature. Guards against future drift where one
        // side learns a new code but the other doesn't.
        let original = NativeSignature {
            params: vec![
                ValType::I32,
                ValType::Bytes,
                ValType::F64,
                ValType::String,
                ValType::I64,
            ],
            results: vec![ValType::F32],
        };
        let s = deferred_natives::signature_string(&original).expect("writer");
        let parsed =
            deferred_natives::parse_signature_string(s.to_str().unwrap()).expect("parser");
        assert_eq!(parsed.params, original.params);
        assert_eq!(parsed.results, original.results);
    }

    #[test]
    fn parser_rejects_bare_star_with_specific_message() {
        // `*` without a following `~` is the guidance's canonical
        // grammar error; the message must call out that `*` must pair
        // with `~` so a caller doesn't guess.
        let err = deferred_natives::parse_signature_string("(*)")
            .expect_err("bare `*` must fail");
        assert!(
            err.message.contains("`*` must be followed by `~`"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_bare_tilde_with_specific_message() {
        // A `~` in any position other than immediately after `*` is a
        // grammar violation. Two placements to test: leading (before
        // any `*`) and trailing (after some other code).
        let err = deferred_natives::parse_signature_string("(~)")
            .expect_err("bare `~` must fail");
        assert!(
            err.message.contains("`~` only valid after `*`"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::parse_signature_string("($~)")
            .expect_err("`~` after `$` must fail");
        assert!(
            err.message.contains("`~` only valid after `*`"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_bytes_string_in_result_slot() {
        // Symmetry with the writer — `*` / `$` after `)` are
        // parameter-only.
        let err = deferred_natives::parse_signature_string("()*~")
            .expect_err("`*~` in return position must fail");
        assert!(
            err.message.contains("result position"),
            "unexpected err: {}",
            err.message,
        );
        let err = deferred_natives::parse_signature_string("()$")
            .expect_err("`$` in return position must fail");
        assert!(
            err.message.contains("result position"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_externref_r_with_specific_message() {
        // `r` is deferred (no adapter-wamr caller); the parser must
        // surface a clear "not supported" message rather than silently
        // producing garbage.
        let err = deferred_natives::parse_signature_string("(r)")
            .expect_err("`r` must fail");
        assert!(
            err.message.contains("externref"),
            "unexpected err: {}",
            err.message,
        );
    }

    #[test]
    fn parser_rejects_structural_errors() {
        // Missing `(`, missing `)`, and trailing garbage after result.
        assert!(deferred_natives::parse_signature_string("i)").is_err());
        assert!(deferred_natives::parse_signature_string("(i").is_err());
        assert!(deferred_natives::parse_signature_string("(i)ii").is_err());
    }

    #[test]
    fn parser_accepts_empty_params_and_no_return() {
        let sig = deferred_natives::parse_signature_string("()")
            .expect("empty sig must parse");
        assert!(sig.params.is_empty());
        assert!(sig.results.is_empty());
    }

    #[test]
    fn crate_root_reexport_of_parse_signature_string_is_reachable() {
        // Guardrail: parse_signature_string is publicly re-exported
        // at the crate root for downstream embedders. Prove the
        // re-export resolves so a downstream `host_wamr::…` path
        // stays valid.
        let sig: NativeSignature = crate::parse_signature_string("(*~$)i").expect("re-export");
        assert_eq!(sig.params.len(), 2);
        assert_eq!(sig.results, vec![ValType::I32]);
    }
}
