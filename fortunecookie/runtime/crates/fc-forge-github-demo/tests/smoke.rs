//! Smoke test — run the `fc-forge-github-demo` binary and assert
//! the six-step FC-0029 §54 walk-through appears in stdout in
//! order. Guards against silent breakage of the demo when
//! upstream substrate APIs shift.

use std::process::Command;

#[test]
fn demo_prints_all_six_steps_in_order() {
    let out = Command::new(env!("CARGO_BIN_EXE_fc-forge-github-demo"))
        .output()
        .expect("run fc-forge-github-demo");
    assert!(
        out.status.success(),
        "demo must exit 0 — stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // Expected six-step order (see main.rs).
    let markers = [
        "1. Prepared merge(",
        "2. Manager returned Waiting",
        "3. Reviewer",
        "4. Manager terminalised:",
        "5. verify_binding: OK",
        "6. Swapped PR to #9999",
        "Demo complete",
    ];
    let mut cursor = 0;
    for m in markers {
        let idx = stdout[cursor..]
            .find(m)
            .unwrap_or_else(|| panic!("marker {m:?} missing from stdout: {stdout}"));
        cursor += idx + m.len();
    }
}
