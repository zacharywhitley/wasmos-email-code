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
//! 2. For every signature carrying `x5chain` evidence, parses the
//!    CBOR array of DER certs and (if `rekor-inclusion` is also
//!    present) the Rekor entry.
//! 3. Runs full X.509 path validation: verifies each hop's
//!    ECDSA-P256 signature under the next cert's SPKI, enforces
//!    name chaining, per-hop validity against Rekor's
//!    `integratedTime` (or skips the temporal check when there is
//!    no Rekor entry), and terminates the chain at the configured
//!    Fulcio-root SHA-256 fingerprint. Leaf must carry the
//!    `codeSigning` EKU; intermediates must carry
//!    `basicConstraints.cA = true`.
//! 4. Extracts the OIDC `(issuer, subject)` from the leaf cert and
//!    matches against the compile-time-embedded allowlist.
//! 5. If Rekor evidence is present, checks the log-ID allowlist and
//!    reconstructs the RFC 6962 Merkle root from the leaf body + audit
//!    path, comparing against the log-signed `rootHash`.
//! 6. Any failure → `deny` (with a code + human message). No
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
pub mod path;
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
    use crate::{oidc, path, rekor, x5chain};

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

                // ─── 2. Parse Rekor (if present) up-front ─────────
                //
                // We need the integratedTime for the per-hop cert
                // validity check inside the chain walker. Decode
                // Rekor first when present; leave the log-ID +
                // Merkle checks below so they only run after the
                // chain itself has validated.
                let rekor_inclusion = match rekor_bytes {
                    Some(rk) => match rekor::decode(&rk.data) {
                        Ok(r) => Some(r),
                        Err(e) => {
                            return deny(
                                "fc.verifier-sigstore.malformed-rekor-inclusion",
                                format!("signature {}: {}", id.index, e),
                            );
                        }
                    },
                    None => None,
                };
                let now_for_chain = rekor_inclusion.as_ref().map(|r| r.integrated_time);

                // ─── 3. Full X.509 path validation ────────────────
                //
                // Walk the chain leaf→root: verify each cert's
                // signature under the next cert's SPKI (ECDSA-P256
                // only — Fulcio's universal choice today), enforce
                // name chaining, per-hop validity against
                // integratedTime, root-fingerprint terminal check,
                // leaf-cert `codeSigning` EKU, and
                // basicConstraints.cA on every intermediate.
                //
                // In the --no-rekor case we don't have an
                // authoritative signing time; `None` skips the
                // temporal check but keeps every crypto/name check.
                if let Err(e) = path::validate_chain(
                    &chain,
                    FULCIO_ROOT_DER_SHA256.as_ref(),
                    now_for_chain,
                    CLOCK_SKEW_SECS,
                ) {
                    return deny(
                        "fc.verifier-sigstore.chain-invalid",
                        format!("signature {}: {}", id.index, e),
                    );
                }

                // ─── 4. OIDC identity extraction + allowlist ──────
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

                // ─── 5. Rekor log-ID + Merkle-inclusion checks ────
                //
                // The Rekor evidence entry is OPTIONAL — a signer
                // MAY omit Rekor entirely (see the `--no-rekor`
                // mode in examples/sigstore-cookie). When present:
                // (a) its log-ID must be in the operator allowlist
                // (transport trust), and (b) its inclusion proof
                // must cryptographically reconstruct to the
                // log-signed rootHash (RFC 6962 §2.1.1). The
                // per-hop cert-validity check against integratedTime
                // is already handled by path::validate_chain above.
                if let Some(inclusion) = &rekor_inclusion {
                    if !rekor::log_id_allowed(inclusion, REKOR_TRUSTED_LOG_IDS) {
                        return deny(
                            "fc.verifier-sigstore.rekor-log-not-trusted",
                            format!(
                                "signature {} Rekor log-ID {:?} is not in \
                                 this verifier's configured allowlist",
                                id.index, inclusion.log_id,
                            ),
                        );
                    }
                    if let Some(proof) = &inclusion.inclusion_proof {
                        if let Err(e) = rekor::verify_inclusion(&inclusion.body, proof) {
                            return deny(
                                "fc.verifier-sigstore.rekor-inclusion-invalid",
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
