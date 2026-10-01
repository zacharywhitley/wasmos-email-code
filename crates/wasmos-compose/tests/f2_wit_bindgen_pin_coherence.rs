//! F2 workaround regression guard — verifies that s3-wasm and
//! aws-sigv4-wasm's shim-emitted WASI import versions MATCH
//! across their component binaries. The F2 close relies on both
//! consumers coming out of wit-bindgen-rt's adapter shim at the
//! same WASI patch versions (both @0.2.6 as of 2026-09-30, driven
//! by both consumer world.wit files declaring 0.2.3).
//!
//! If a wit-bindgen or wit-bindgen-rt upgrade changes the shim's
//! WASI version pin per-interface, the two consumers could drift
//! apart (one lands on 0.2.6, the other on 0.2.8), reviving the
//! F2 skew that the workload alignment originally sidestepped.
//! This test catches that drift at CI time.
//!
//! Opt-in via `WASMOS_S3_WASM_F1=1` because the two wasm blobs
//! must exist first (same gate as the sister s3_wasm_f1_repro
//! test). Prerequisite:
//!
//! ```bash
//! (cd s3-wasm && cargo component build --release --target wasm32-wasip2)
//! (cd aws-sigv4-wasm && cargo component build --release --target wasm32-wasip2)
//! WASMOS_S3_WASM_F1=1 cargo test -p wasmos-compose --test f2_wit_bindgen_pin_coherence
//! ```
//!
//! The test extracts every `wasi:*@x.y.z` versioned interface
//! name from both components' binary strings (via embedded WIT
//! metadata) and asserts the two sets reference the SAME patch
//! versions for each WASI package name.
//!
//! When this test fires red, F2's workload alignment has decayed:
//! either rebuild both components with coherent WIT world
//! declarations, pin wit-bindgen-rt back to a version that pins
//! WASI consistently, or revisit the F2 ledger for the current
//! wit-bindgen-rt pin behaviour.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Extract the WASI package → version map from component bytes by
/// scanning for `wasi:<pkg>/<iface>@<version>` strings embedded by
/// wit-bindgen-rt in the component's imported-type section. Returns
/// a canonical map of `pkg → set-of-versions-seen` so a consumer
/// with multiple interface imports from the same WASI package shows
/// up with one entry per observed patch version.
fn wasi_versions_from_wasm(bytes: &[u8]) -> BTreeMap<String, std::collections::BTreeSet<String>> {
    // Lazily scan the bytes for the `ty-wasi:<pkg>/<iface>@<ver>`
    // prefix. These show up as human-readable type-identity hints
    // the component model records.
    let mut out: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    let marker = b"ty-wasi:";
    let mut idx = 0usize;
    while idx + marker.len() < bytes.len() {
        // Find next marker.
        let Some(found) = bytes[idx..].windows(marker.len()).position(|w| w == marker) else {
            break;
        };
        let start = idx + found + 3; // skip "ty-"
        // Read until '@' or non-ASCII-identifier char.
        let mut end = start;
        while end < bytes.len() && {
            let b = bytes[end];
            b.is_ascii_alphanumeric()
                || b == b':'
                || b == b'/'
                || b == b'-'
                || b == b'.'
                || b == b'_'
                || b == b'@'
        } {
            end += 1;
        }
        let raw = match std::str::from_utf8(&bytes[start..end]) {
            Ok(s) => s,
            Err(_) => {
                idx = end + 1;
                continue;
            }
        };
        // Parse `wasi:pkg/iface@version`.
        if let Some((base, ver)) = raw.split_once('@') {
            if let Some((wasi_colon_pkg, _iface)) = base.split_once('/') {
                if let Some(pkg) = wasi_colon_pkg.strip_prefix("wasi:") {
                    out.entry(pkg.to_string())
                        .or_default()
                        .insert(ver.to_string());
                }
            }
        }
        idx = end + 1;
    }
    out
}

#[test]
fn s3_wasm_and_aws_sigv4_wasm_share_wasi_versions() {
    if std::env::var("WASMOS_S3_WASM_F1").is_err() {
        eprintln!(
            "f2_wit_bindgen_pin_coherence: skipped — set WASMOS_S3_WASM_F1=1 and build \
             both wasm32-wasip2 components first (see module doc)"
        );
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let s3 = root.join("s3-wasm/target/wasm32-wasip2/release/s3-wasm.wasm");
    let sig = root.join("aws-sigv4-wasm/target/wasm32-wasip2/release/aws_sigv4_wasm.wasm");
    let (Ok(s3_bytes), Ok(sig_bytes)) = (std::fs::read(&s3), std::fs::read(&sig)) else {
        eprintln!("skipped — rebuild both wasm32-wasip2 components first");
        return;
    };
    let s3_versions = wasi_versions_from_wasm(&s3_bytes);
    let sig_versions = wasi_versions_from_wasm(&sig_bytes);

    eprintln!("s3-wasm WASI versions:    {s3_versions:?}");
    eprintln!("aws-sigv4-wasm versions:  {sig_versions:?}");

    // For every WASI package present in BOTH components, the version
    // sets must be identical. If one has @0.2.6 and the other has
    // @0.2.8 for the SAME package, F2's workload-alignment
    // workaround has decayed and compose will fail on the next
    // s3_wasm_f1_repro run.
    let mut drift_findings: Vec<String> = Vec::new();
    for (pkg, s3_set) in s3_versions.iter() {
        let Some(sig_set) = sig_versions.get(pkg) else {
            continue;
        };
        if s3_set != sig_set {
            drift_findings.push(format!(
                "wasi:{pkg} drift: s3-wasm = {s3_set:?}, aws-sigv4-wasm = {sig_set:?}"
            ));
        }
    }
    assert!(
        drift_findings.is_empty(),
        "F2 WORKAROUND DECAYED — wit-bindgen-rt shim is now pinning different WASI \
         versions across s3-wasm and aws-sigv4-wasm. Rebuild both components with \
         coherent WIT world declarations, or revisit the F2 ledger for the current \
         pin behaviour.\n\nFindings:\n  * {}",
        drift_findings.join("\n  * ")
    );
}
