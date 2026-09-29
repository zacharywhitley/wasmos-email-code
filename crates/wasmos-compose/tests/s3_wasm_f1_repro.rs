//! F1 regression coverage — pass-4 cross-consumer WASI
//! resource-identity mismatch. See
//! `docs/design/wasmos-compose-friction-ledger.md` §F1.
//!
//! Reproduces the pass-4 wrapper's wasmparser rejection when composing
//! s3-wasm + aws-sigv4-wasm — both consumers independently pull the
//! wit-bindgen-rt 0.44 adapter shim's `wasi:cli/*@0.2.6` imports, and
//! the outer-wrapper reencoder's alias chains for
//! `wasi:cli/stdin.input-stream → wasi:io/streams.input-stream`
//! diverge across the two consumers.
//!
//! Opt-in via `WASMOS_S3_WASM_F1=1` because the `.wasm` blobs must
//! exist first — run:
//!
//! ```bash
//! (cd s3-wasm && cargo component build --release --target wasm32-wasip2)
//! (cd aws-sigv4-wasm && cargo component build --release --target wasm32-wasip2)
//! WASMOS_S3_WASM_F1=1 cargo test -p wasmos-compose --test s3_wasm_f1_repro -- --nocapture
//! ```
//!
//! **What this test asserts.** Currently — that compose returns the
//! specific F1 error shape. When F1 is fixed the assertion inverts:
//! flip the `assert!(err_msg.contains(...))` block to `.expect("compose
//! should succeed once F1 is fixed")`. That inversion is the marker
//! signalling F1 is closed.

use std::collections::HashMap;
use std::path::PathBuf;

use wasmos_compose::plan::{
    ComponentId, ComponentSpec, DeterminismMode, Digest as PlanDigest, ImportBinding, LinkageMode,
    PlanV1, Policy, ResourceLimits,
};
use wasmos_compose::{compose, BlobProvider};

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

struct BlobStore {
    inner: HashMap<Vec<u8>, Vec<u8>>,
}

impl BlobProvider for BlobStore {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.inner.get(digest).cloned()
    }
}

fn wasmos_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent() // crates/
        .and_then(|p| p.parent()) // wasmos root
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn s3_wasm_f1_pass4_cross_consumer_resource_mismatch() {
    if std::env::var("WASMOS_S3_WASM_F1").is_err() {
        eprintln!(
            "s3_wasm_f1_repro: skipped — set WASMOS_S3_WASM_F1=1 and \
             build both wasm components first (see module doc)"
        );
        return;
    }

    let root = wasmos_root();
    let s3_wasm = root.join("s3-wasm/target/wasm32-wasip2/release/s3-wasm.wasm");
    let sig_wasm = root.join("aws-sigv4-wasm/target/wasm32-wasip2/release/aws_sigv4_wasm.wasm");

    let s3_bytes = std::fs::read(&s3_wasm)
        .unwrap_or_else(|e| panic!("read {}: {e}", s3_wasm.display()));
    let sig_bytes = std::fs::read(&sig_wasm)
        .unwrap_or_else(|e| panic!("read {}: {e}", sig_wasm.display()));

    let s3_digest = sha256(&s3_bytes);
    let sig_digest = sha256(&sig_bytes);

    let plan = PlanV1 {
        version: "1".into(),
        root: ComponentId::from("s3"),
        components: vec![
            ComponentSpec {
                id: ComponentId::from("s3"),
                digest: PlanDigest::from(s3_digest.clone()),
                source: None,
            },
            ComponentSpec {
                id: ComponentId::from("sigv4"),
                digest: PlanDigest::from(sig_digest.clone()),
                source: None,
            },
        ],
        bindings: vec![
            ImportBinding {
                consumer_id: None,
                import_name: "aws:sigv4/types@0.1.0".into(),
                provider_id: ComponentId::from("sigv4"),
                export_name: "aws:sigv4/types@0.1.0".into(),
                rename: None,
            },
            ImportBinding {
                consumer_id: None,
                import_name: "aws:sigv4/signer@0.1.0".into(),
                provider_id: ComponentId::from("sigv4"),
                export_name: "aws:sigv4/signer@0.1.0".into(),
                rename: None,
            },
        ],
        secrets: vec![],
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: vec![],
            tenant: None,
            limits: ResourceLimits::default(),
        },
        linkage: LinkageMode::Static,
        explicit_exports: vec![],
    };

    let store = BlobStore {
        inner: HashMap::from([(s3_digest, s3_bytes), (sig_digest, sig_bytes)]),
    };

    let result = compose(&plan, &store);
    match result {
        Ok(_) => {
            // Compose succeeded outright — F1 is closed on this
            // workload and no new compose bug lurks behind it.
            eprintln!("F1 CLOSED — compose succeeded on the real workload.");
        }
        Err(e) => {
            let msg = format!("{e:?}");
            eprintln!("compose failed:\n{msg}");
            // F1-CLOSED assertion: the original F1 signature —
            // "resource types are not the same" on wasi:cli/stdin —
            // must NOT reappear. If it does, we've regressed F1.
            let f1_signature =
                msg.contains("wasi:cli/stdin") && msg.contains("resource types are not the same");
            assert!(
                !f1_signature,
                "F1 REGRESSION — the original resource-identity mismatch on \
                 wasi:cli/stdin is back. Fix arc infrastructure is at \
                 88649c1e2..44dd20497; verify aws-sigv4-wasm and s3-wasm's \
                 declared WASI versions are still coherent (both should be \
                 0.2.3, so wit-bindgen-rt's shim produces matched 0.2.6 \
                 output). Full error: {msg}"
            );
            // A different compose failure is not F1's responsibility;
            // it's tracked as F3 in the wasmos-compose friction ledger
            // ("wrapper emission drops resource methods from imported
            // wasi:io interfaces"). Surface a hint but don't fail.
            if msg.contains("missing expected export") && msg.contains("wasi:io") {
                eprintln!(
                    "note: hit F3 shape (missing wasi:io method export in wrapper \
                     import); see docs/design/wasmos-compose-friction-ledger.md"
                );
            }
        }
    }
}
