//! Integration test for Option E Phase 2d — the packed resource-table
//! primitive in the JS_RUNTIME string.
//!
//! Two layers:
//!   1. Shape assertions on the emitted runtime string (always run).
//!   2. Behavioral verification through Node (skipped if `node` is not
//!      on PATH — matches the discipline in tests/jspi.rs).
//!
//! The primitive is standalone additive per Phase 2a Option (b); this
//! test exists so Phase 2c's emitter wiring can rely on the runtime
//! contract without waiting for a full integration path.

use std::process::{Command, Stdio};

use wit_js_bindgen::marshal::JS_RUNTIME;

// ── 1. Shape assertions on the runtime string ───────────────────────

#[test]
fn runtime_exports_make_resource_table() {
    assert!(
        JS_RUNTIME.contains("function _makeResourceTable("),
        "expected _makeResourceTable() in JS_RUNTIME"
    );
}

#[test]
fn runtime_exports_create_own_and_borrow_helpers() {
    for name in ["_rscTableCreateOwn", "_rscTableCreateBorrow"] {
        assert!(
            JS_RUNTIME.contains(&format!("function {name}(")),
            "expected {name}() in JS_RUNTIME"
        );
    }
}

#[test]
fn runtime_exports_get_and_remove_helpers() {
    for name in ["_rscTableGet", "_rscTableRemove"] {
        assert!(
            JS_RUNTIME.contains(&format!("function {name}(")),
            "expected {name}() in JS_RUNTIME"
        );
    }
}

#[test]
fn runtime_exports_capture_table_helpers() {
    for name in [
        "_rscCaptureSet",
        "_rscCaptureGetWrapper",
        "_rscCaptureGetRep",
        "_rscCaptureDelete",
    ] {
        assert!(
            JS_RUNTIME.contains(&format!("function {name}(")),
            "expected {name}() in JS_RUNTIME"
        );
    }
}

#[test]
fn runtime_declares_t_flag_and_handle_tables() {
    assert!(
        JS_RUNTIME.contains("const T_FLAG = 1 << 30;"),
        "expected T_FLAG constant with canonical value in JS_RUNTIME"
    );
    assert!(
        JS_RUNTIME.contains("const HANDLE_TABLES = [];"),
        "expected HANDLE_TABLES registry declaration in JS_RUNTIME"
    );
}

// ── 2. Behavioral verification via Node subprocess ──────────────────

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Runs a Node driver that consumes JS_RUNTIME + a small test suite
/// piped via stdin. Returns the driver's stdout+stderr; a non-zero
/// exit fails the calling test.
fn run_node_driver(driver_js: &str) -> String {
    let program = format!("{}\n{}\n", JS_RUNTIME, driver_js);
    let mut child = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn node");
    // No stdin required for --input-type=module + -e; close it so
    // node doesn't wait.
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait node");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "node driver failed (exit {:?})\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        out.status.code()
    );
    format!("{stdout}{stderr}")
}

#[test]
fn round_trip_own_and_borrow_through_node() {
    if !node_available() {
        eprintln!("skipping: node not on PATH");
        return;
    }
    let driver = r#"
        const t = _makeResourceTable(7);
        if (HANDLE_TABLES[7] !== t) throw new Error("scope-index registration failed");

        const h_own    = _rscTableCreateOwn(t, 42);
        const h_borrow = _rscTableCreateBorrow(t, 99);
        if (h_own === 0 || h_borrow === 0) throw new Error("handle 0 must be reserved");
        if (h_own === h_borrow) throw new Error("distinct create calls must yield distinct handles");

        const eo = _rscTableGet(t, h_own);
        if (eo.rep !== 42 || eo.owned !== true) throw new Error("own entry lost fidelity");
        const eb = _rscTableGet(t, h_borrow);
        if (eb.rep !== 99 || eb.owned !== false) throw new Error("borrow entry lost fidelity");

        const ro = _rscTableRemove(t, h_own);
        if (ro.rep !== 42 || ro.owned !== true) throw new Error("removed own entry lost fidelity");

        // slot reuse: next create should recycle the freed handle
        const h_reused = _rscTableCreateBorrow(t, 7);
        if (h_reused !== h_own) throw new Error("free-list slot reuse failed");

        console.log("RESOURCE_TABLE_OWN_BORROW_OK");
    "#;
    let out = run_node_driver(driver);
    assert!(
        out.contains("RESOURCE_TABLE_OWN_BORROW_OK"),
        "driver did not print success sentinel\noutput:\n{out}"
    );
}

#[test]
fn capture_table_preserves_identity_through_node() {
    if !node_available() {
        eprintln!("skipping: node not on PATH");
        return;
    }
    let driver = r#"
        const t = _makeResourceTable(0);
        const wrapper = { kind: "wrapper", id: 12345 };
        _rscCaptureSet(t, 500, wrapper);
        const back = _rscCaptureGetWrapper(t, 500);
        if (back !== wrapper) throw new Error("captureTable did not preserve wrapper identity");
        const rep = _rscCaptureGetRep(t, wrapper);
        if (rep !== 500) throw new Error("captureTable reverse lookup lost rep");
        _rscCaptureDelete(t, 500);
        if (_rscCaptureGetWrapper(t, 500) !== undefined) throw new Error("delete failed rep->wrapper");
        if (_rscCaptureGetRep(t, wrapper) !== undefined) throw new Error("delete failed wrapper->rep");
        console.log("CAPTURE_TABLE_IDENTITY_OK");
    "#;
    let out = run_node_driver(driver);
    assert!(
        out.contains("CAPTURE_TABLE_IDENTITY_OK"),
        "driver did not print success sentinel\noutput:\n{out}"
    );
}

#[test]
fn handle_zero_and_stale_are_rejected_through_node() {
    if !node_available() {
        eprintln!("skipping: node not on PATH");
        return;
    }
    let driver = r#"
        const t = _makeResourceTable(3);
        let threw = false;
        try { _rscTableGet(t, 0); } catch (e) { threw = /reserved/.test(String(e.message)); }
        if (!threw) throw new Error("handle 0 get should have thrown 'reserved'");

        threw = false;
        try { _rscTableRemove(t, 0); } catch (e) { threw = /reserved/.test(String(e.message)); }
        if (!threw) throw new Error("handle 0 remove should have thrown 'reserved'");

        const h = _rscTableCreateOwn(t, 1);
        _rscTableRemove(t, h);
        threw = false;
        try { _rscTableGet(t, h); } catch (e) { threw = /freed or out-of-range/.test(String(e.message)); }
        if (!threw) throw new Error("stale handle get should have thrown 'freed or out-of-range'");

        threw = false;
        try { _rscTableRemove(t, h); } catch (e) { threw = /freed or out-of-range/.test(String(e.message)); }
        if (!threw) throw new Error("double-remove should have thrown 'freed or out-of-range'");

        console.log("HANDLE_ZERO_AND_STALE_REJECTED_OK");
    "#;
    let out = run_node_driver(driver);
    assert!(
        out.contains("HANDLE_ZERO_AND_STALE_REJECTED_OK"),
        "driver did not print success sentinel\noutput:\n{out}"
    );
}

#[test]
fn scope_index_registration_survives_multiple_tables_through_node() {
    if !node_available() {
        eprintln!("skipping: node not on PATH");
        return;
    }
    let driver = r#"
        const t1 = _makeResourceTable(1);
        const t2 = _makeResourceTable(2);
        const t3 = _makeResourceTable(3);
        if (HANDLE_TABLES[1] !== t1) throw new Error("scope 1 registration lost");
        if (HANDLE_TABLES[2] !== t2) throw new Error("scope 2 registration lost");
        if (HANDLE_TABLES[3] !== t3) throw new Error("scope 3 registration lost");
        // Distinct tables must not share slot indices.
        const h1 = _rscTableCreateOwn(t1, 100);
        const h2 = _rscTableCreateOwn(t2, 200);
        if (_rscTableGet(t1, h1).rep !== 100) throw new Error("scope-1 rep lost");
        if (_rscTableGet(t2, h2).rep !== 200) throw new Error("scope-2 rep lost");
        // t3 stays empty; slot 0 rejection still applies.
        let threw = false;
        try { _rscTableGet(t3, 1); } catch (e) { threw = /freed or out-of-range/.test(String(e.message)); }
        if (!threw) throw new Error("empty-scope handle 1 should have thrown out-of-range");
        console.log("SCOPE_REGISTRATION_OK");
    "#;
    let out = run_node_driver(driver);
    assert!(
        out.contains("SCOPE_REGISTRATION_OK"),
        "driver did not print success sentinel\noutput:\n{out}"
    );
}

#[test]
fn make_resource_table_rejects_bad_scope_index_through_node() {
    if !node_available() {
        eprintln!("skipping: node not on PATH");
        return;
    }
    let driver = r#"
        function shouldThrow(fn, tag) {
            let threw = false;
            try { fn(); } catch (e) { threw = /non-negative integer/.test(String(e.message)); }
            if (!threw) throw new Error(tag + ": expected non-negative integer error");
        }
        shouldThrow(() => _makeResourceTable(-1), "negative");
        shouldThrow(() => _makeResourceTable(1.5), "fractional");
        shouldThrow(() => _makeResourceTable("0"), "string");
        console.log("SCOPE_INDEX_VALIDATION_OK");
    "#;
    let out = run_node_driver(driver);
    assert!(
        out.contains("SCOPE_INDEX_VALIDATION_OK"),
        "driver did not print success sentinel\noutput:\n{out}"
    );
}
