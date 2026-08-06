//! Reference Stage-2 verifier component for sigstore-signed
//! FortuneCookie artifacts (FC-0006 § Stage 2).
//!
//! This crate builds two things at once:
//!
//! - **A WebAssembly component** (`crate-type = ["cdylib"]`) that
//!   targets the FC-0004 `verify` role. Built with
//!   `cargo component build --release` from this directory, targeting
//!   `wasm32-unknown-unknown` (see `.cargo/config.toml`).
//! - **A native rlib** with unit-testable pure-Rust helpers
//!   (`x5chain`, `oidc`, `rekor`, `fulcio` modules). Native tests
//!   under `tests/` and inside each module can be run with
//!   `cargo test --target <host-triple>` — the `.cargo/config.toml`
//!   default target is wasm, so an explicit target override is
//!   required. See the crate README for the exact command.
//!
//! # Runtime behaviour
//!
//! On each `verify(ctx)` call the component:
//!
//! 1. Iterates the artifact's signature table via
//!    `fortunecookie:evidence/signatures@0.1.0`.
//! 2. For every signature carrying `x5chain` evidence, extracts the
//!    OIDC `(issuer, subject)` from the end-entity cert and checks
//!    it against the compile-time-embedded allowlist.
//! 3. If the signature also carries `rekor-inclusion` evidence,
//!    checks the log-ID against the compile-time-embedded allowlist.
//! 4. Presented chain root's SHA-256 must match the configured
//!    `FULCIO_ROOT_DER_SHA256` fingerprint (stub for full path
//!    validation — see `fulcio.rs`).
//! 5. Any failure → `deny` (with a code + human message). No
//!    sigstore-evidenced signatures at all → `abstain`. Everything
//!    passing → `allow`.
//!
//! The full list of checks the MVP enforces vs stubs is in the crate
//! README under "What this component enforces".

// Pure-Rust modules — compile for both wasm and native. Native
// `cargo test --target <host>` exercises these; the wasm build
// invokes them from the `verify` guest export below.
pub mod fulcio;
pub mod oidc;
pub mod rekor;
pub mod x5chain;

/// Compile-time trust config baked in by `build.rs`. Reading `OUT_DIR`
/// keeps the config source-of-truth in one place and out of the crate
/// tree, so `cargo publish` never ships a copy of somebody's Fulcio
/// root by accident. See the crate README for the env vars that shape
/// this file.
pub mod config {
    include!(concat!(env!("OUT_DIR"), "/config.rs"));
}

// ─── Guest surface — wasm-only ─────────────────────────────────────────
//
// The wit-bindgen'd bindings + the `Guest` impl only exist when
// compiling for `wasm32-unknown-unknown` under `cargo component
// build`. Native `cargo test` sees only the pure-Rust helpers above,
// which keeps the test surface honest (nothing behind bindings can
// be exercised natively anyway) and avoids depending on a generated
// `src/bindings.rs` that only exists after a wasm build.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings;

// Fail-closed getrandom backend. x509-cert transitively depends on
// getrandom, whose default build refuses `wasm32-unknown-unknown`
// because there's no OS RNG on that target. Verification never
// actually invokes the RNG (only signing / ephemeral-key generation
// does; we don't sign here). Same rationale as
// runtime/crates/fc-admission-component and
// runtime/crates/fc-opa-bridge.
#[cfg(target_arch = "wasm32")]
getrandom::register_custom_getrandom!(fail_closed_getrandom);
#[cfg(target_arch = "wasm32")]
fn fail_closed_getrandom(_dest: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

#[cfg(target_arch = "wasm32")]
mod guest {
    use crate::bindings::exports::fortunecookie::core::verify::Guest;
    use crate::bindings::fortunecookie::core::types::{Decision, DenyReason};
    use crate::bindings::fortunecookie::evidence::signatures as sigs;
    use crate::bindings::fortunecookie::types::context::Ctx;

    use crate::config::{
        CLOCK_SKEW_SECS, FULCIO_ROOT_DER_SHA256, OIDC_ALLOWLIST, REKOR_TRUSTED_LOG_IDS,
    };
    use crate::{fulcio, oidc, rekor, x5chain};

    // The FC-0006 evidence-kind spelling MUST be `x5chain` and
    // `rekor-inclusion`. Mirrored here as consts (rather than
    // imported from fc-signature) so the guest keeps a minimal
    // dependency graph — those kind names are part of the
    // portability contract per FC-0006 §Registered evidence labels.
    const EVIDENCE_KIND_X5CHAIN: &str = "x5chain";
    const EVIDENCE_KIND_REKOR: &str = "rekor-inclusion";

    pub struct Component;

    impl Guest for Component {
        fn verify(_c: &Ctx) -> Decision {
            // The ctx borrow is unused today — this verifier is a
            // pure function over the artifact's signature table. A
            // follow-up could read `ctx.now()` to enforce the cert
            // NotBefore/NotAfter window; that's a listed TODO in
            // the crate README.

            let ids = sigs::list();
            let mut saw_sigstore_evidence = false;

            for id in ids {
                let entries = sigs::get_evidence(id);
                let x5chain_bytes =
                    entries.iter().find(|e| e.kind == EVIDENCE_KIND_X5CHAIN);
                let rekor_bytes =
                    entries.iter().find(|e| e.kind == EVIDENCE_KIND_REKOR);

                let Some(x5) = x5chain_bytes else {
                    // Signature has no x5chain — this verifier does
                    // not apply to it. Move on. We do NOT deny here:
                    // the artifact may have other signatures (e.g.
                    // a native did:key signer) that this component
                    // was never meant to enforce.
                    continue;
                };
                saw_sigstore_evidence = true;

                // ─── Unconfigured-build guard ─────────────────────
                //
                // If the deployer built this component without
                // populating any trust roots, every allowlist is
                // empty and there's nothing meaningful to check.
                // Fail closed: a sigstore-evidenced signature that
                // reaches an unconfigured verifier is a
                // misconfiguration, not an authorised artifact.
                if OIDC_ALLOWLIST.is_empty() && REKOR_TRUSTED_LOG_IDS.is_empty()
                    && FULCIO_ROOT_DER_SHA256.is_none()
                {
                    return deny(
                        "fc.verifier-sigstore.unconfigured",
                        format!(
                            "signature {} carries sigstore evidence but this \
                             verifier was built with no Fulcio root, no Rekor \
                             log-ID allowlist, and no OIDC identity allowlist. \
                             See the verifier-sigstore README for the \
                             FC_SIGSTORE_* env vars build.rs consumes.",
                            id.index
                        ),
                    );
                }

                // ─── 1. Parse x5chain ─────────────────────────────
                let chain = match x5chain::decode(&x5.data) {
                    Ok(c) => c,
                    Err(e) => {
                        return deny(
                            "fc.verifier-sigstore.malformed-x5chain",
                            format!("signature {}: {}", id.index, e),
                        );
                    }
                };

                // ─── 2. Fulcio-root fingerprint check (stub) ──────
                //
                // TODO: promote to full X.509 path validation.
                // Reach for the `x509-path` crate (already in the
                // runtime workspace via fc-principal-resolver-pkcs11)
                // and walk leaf→root, verifying each signature.
                if let Err(e) = fulcio::check_root_fingerprint(
                    &chain,
                    FULCIO_ROOT_DER_SHA256.as_ref(),
                ) {
                    return deny(
                        "fc.verifier-sigstore.fulcio-root-mismatch",
                        format!("signature {}: {}", id.index, e),
                    );
                }

                // ─── 3. OIDC identity extraction + allowlist ──────
                let identity = match oidc::extract(&chain[0]) {
                    Ok(i) => i,
                    Err(e) => {
                        return deny(
                            "fc.verifier-sigstore.oidc-extract",
                            format!("signature {}: {}", id.index, e),
                        );
                    }
                };
                if !oidc::is_allowed(&identity, OIDC_ALLOWLIST) {
                    return deny(
                        "fc.verifier-sigstore.oidc-not-allowlisted",
                        format!(
                            "signature {} OIDC identity (issuer={:?}, \
                             subject={:?}) is not in this verifier's \
                             configured allowlist",
                            id.index, identity.issuer, identity.subject,
                        ),
                    );
                }

                // ─── 4. Rekor log-ID check (stub) ─────────────────
                //
                // The Rekor evidence entry is OPTIONAL — a signer
                // MAY omit Rekor entirely (see the `--no-rekor`
                // mode in examples/sigstore-cookie). If it's absent,
                // move on. If it's present, its log-ID must be in
                // the allowlist. Cryptographic verification of the
                // Merkle inclusion proof is TODO — see rekor.rs.
                if let Some(rk) = rekor_bytes {
                    let inclusion = match rekor::decode(&rk.data) {
                        Ok(r) => r,
                        Err(e) => {
                            return deny(
                                "fc.verifier-sigstore.malformed-rekor-inclusion",
                                format!("signature {}: {}", id.index, e),
                            );
                        }
                    };
                    if !rekor::log_id_allowed(&inclusion, REKOR_TRUSTED_LOG_IDS) {
                        return deny(
                            "fc.verifier-sigstore.rekor-log-not-trusted",
                            format!(
                                "signature {} Rekor log-ID {:?} is not in \
                                 this verifier's configured allowlist",
                                id.index, inclusion.log_id,
                            ),
                        );
                    }
                    // Cryptographic inclusion check: reconstruct the
                    // RFC 6962 Merkle root from the leaf body + audit
                    // path and compare against the log-signed
                    // rootHash. Skipped when the Rekor deployment
                    // returned an entry without a proof (some queue-
                    // signing configurations do); the log-ID
                    // allowlist is the only trust signal we get in
                    // that case.
                    if let Some(proof) = &inclusion.inclusion_proof {
                        if let Err(e) = rekor::verify_inclusion(&inclusion.body, proof) {
                            return deny(
                                "fc.verifier-sigstore.rekor-inclusion-invalid",
                                format!("signature {}: {}", id.index, e),
                            );
                        }
                    }

                    // Cert-validity window cross-check: Rekor's
                    // integratedTime MUST fall inside the leaf
                    // cert's [NotBefore, NotAfter] window. Fulcio
                    // certs are ~10 minutes long, so a Rekor entry
                    // outside that window is replay of an ancient
                    // signing event. Clock skew tolerance is
                    // configurable via FC_SIGSTORE_CLOCK_SKEW_SECS.
                    match fulcio::extract_validity(&chain[0]) {
                        Ok(validity) => {
                            if let Err(e) = fulcio::validate_integrated_time_in_window(
                                &validity,
                                inclusion.integrated_time,
                                CLOCK_SKEW_SECS,
                            ) {
                                return deny(
                                    "fc.verifier-sigstore.rekor-time-outside-cert-window",
                                    format!("signature {}: {}", id.index, e),
                                );
                            }
                        }
                        Err(e) => {
                            return deny(
                                "fc.verifier-sigstore.cert-validity-parse",
                                format!("signature {}: {}", id.index, e),
                            );
                        }
                    }

                    // TODO: verify the Rekor-operator-signed
                    // `checkpoint` (proof.checkpoint) against a
                    // configured witness public key so the
                    // reconstructed root is anchored to a signed
                    // witness rather than trusted purely via the
                    // log-ID allowlist.
                }

                // TODO: rekor.integrated_time must fall inside the
                // Fulcio cert's NotBefore..NotAfter window. Requires
                // reaching for the leaf cert's tbs_certificate.
                // validity fields. Deferred to a follow-up.
            }

            if !saw_sigstore_evidence {
                // Nothing in this artifact is sigstore-shaped — this
                // component's job is done. Contribute `abstain` so
                // aggregate authorisation is decided by the other
                // verifiers per FC-0005 § Aggregation.
                return Decision::Abstain;
            }

            Decision::Allow
        }
    }

    fn deny(code: &str, message: String) -> Decision {
        Decision::Deny(DenyReason {
            code: code.to_string(),
            message,
        })
    }

    crate::bindings::export!(Component with_types_in crate::bindings);
}
