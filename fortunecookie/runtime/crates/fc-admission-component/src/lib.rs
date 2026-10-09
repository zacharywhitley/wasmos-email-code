//! FortuneCookie admission-controller component.
//!
//! Exports `wasmos:admission/control@0.1.0`. On `admit(request)`:
//! loads a trust config from the host, fetches the workload token by
//! digest, runs `fc_verify::Verifier` plumbing (FC-0005 Phases 1–5)
//! against wasmos's own trust anchor, reads
//! `manifest.static_grants` (FC-0025) as the authoritative grant set,
//! and projects the declared grants into
//! `wasmos:admission/decision`.
//!
//! Design context: `wasmos/docs/adr/0002-fc-admission-integration.md`
//! (§ Concrete integration § fc-admission — the guest component).
//! Wire contracts: `wasmos:admission`, `host:artifact-fetch`,
//! `fortunecookie:admission-config`.
//!
//! Cookies without `static_grants` are rejected — fc-admission cannot
//! execute authorize components from a guest context, so it requires
//! FC-0025 static declarations per FC-0025 § Verifier semantics.

#[allow(warnings)]
mod bindings;

// Fail-closed getrandom backend. Crypto crates (p256, p384, rsa via
// rand_core) transitively depend on getrandom, whose default build
// refuses wasm32-unknown-unknown. Verification never actually calls
// the RNG — only signing does, which admission controllers do not
// perform. If this function ever executes it indicates a bug, and
// returning UNSUPPORTED will surface it as a clean error rather than
// a link failure or an insecure random source.
getrandom::register_custom_getrandom!(fail_closed_getrandom);
fn fail_closed_getrandom(_dest: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

use bindings::exports::wasmos::admission::control::Guest;
use bindings::wasmos::admission::types::{Decision, WorkloadRequest};
use bindings::wasmos::runtime::types::Capability;

use bindings::fortunecookie::admission_config::config as trust_cfg;
use bindings::host::artifact_fetch::fetch as artifact;

use fc_manifest::Principal;
use fc_signature::PublicKey;
use fc_verify::Verifier;

/// Metadata key the executor uses to stage the admission-time clock,
/// per `wasmos:admission/control.wit` § Executor obligations § 5
/// (TOCTOU). Required — no default, no fallback to a bogus clock.
const METADATA_KEY_ADMISSION_TIME: &str = "admission-time";

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // ─── 1. Load trust config from the host ───
        let cfg = match trust_cfg::get_trust_config() {
            Ok(c) => c,
            Err(e) => return deny(format!(
                "trust config unavailable ({}): {}",
                describe_error_category(&e),
                e.message
            )),
        };

        // ─── 2. Read admission-time clock from executor metadata ───
        let now = match get_metadata(&request.metadata, METADATA_KEY_ADMISSION_TIME) {
            Some(s) => match s.parse::<i64>() {
                Ok(n) => n,
                Err(_) => return deny(format!(
                    "metadata `{}` = {:?} is not a valid POSIX timestamp",
                    METADATA_KEY_ADMISSION_TIME, s
                )),
            },
            None => return deny(format!(
                "metadata is missing required `{}` key (executor obligation \
                 per wasmos:admission/control.wit § 5 TOCTOU)",
                METADATA_KEY_ADMISSION_TIME
            )),
        };

        // ─── 3. Fetch the workload token bytes ───
        let token_bytes = match artifact::fetch(&request.digest) {
            Ok(b) => b,
            Err(e) => return deny(format!(
                "fetch({}) failed ({}): {}",
                request.digest,
                describe_fetch_error_category(&e),
                e.message
            )),
        };

        // ─── 4. Build the Verifier from the trust config ───
        let mut builder = Verifier::builder().now(now);
        if let Some(skew) = cfg.clock_skew_seconds {
            builder = builder.skew_seconds(skew);
        }
        if let Some(depth) = cfg.max_chain_depth {
            builder = builder.max_delegation_depth(depth);
        }
        for signer in &cfg.trusted_signers {
            let principal = match parse_principal(&signer.principal) {
                Ok(p) => p,
                Err(msg) => return deny(format!("trust config: {}", msg)),
            };
            let key = match parse_public_key(&signer.algorithm, &signer.key) {
                Ok(k) => k,
                Err(msg) => return deny(format!(
                    "trust config signer `{}`: {}",
                    signer.principal, msg
                )),
            };
            builder = builder.trusted_signer_key(principal, key);
        }
        let verifier = match builder.build() {
            Ok(v) => v,
            Err(e) => return deny(format!("verifier build: {}", e)),
        };

        // ─── 5. Run FC-0005 Phases 1–5 ───
        let verification = match verifier.verify(&token_bytes) {
            Ok(v) => v,
            Err(e) => return deny(format!("verify: {}", e)),
        };

        // ─── 6. Enforce policy-digest pinning ───
        //
        // Trust config may pin a set of policy-cookie digests the
        // operator explicitly authorised as chain roots. When the
        // pin list is non-empty, some cookie in the chain (root or
        // any ancestor, or the current cookie itself) MUST match
        // one of the pinned digests. See FC-0025 § Trust semantics
        // and the wasmos ADR 0002 § Trust chain shape.
        if !cfg.policy_digests.is_empty() {
            let this_id_hex = hex32(&verification.cookie_id);
            let mut chain_hex: Vec<String> = verification
                .delegation_chain
                .iter()
                .map(hex32)
                .collect();
            chain_hex.push(this_id_hex);

            let matched = chain_hex.iter().any(|id_hex| {
                cfg.policy_digests
                    .iter()
                    .any(|pinned| digest_matches(pinned, id_hex))
            });
            if !matched {
                return deny(
                    "no cookie in the verified chain matches an \
                     operator-authorised policy_digest — the chain \
                     is trust-rooted but the specific policy is not \
                     pinned"
                        .to_string(),
                );
            }
        }

        // ─── 7. Read static_grants (FC-0025) ───
        let Some(static_grants) = verification.manifest.static_grants.as_ref() else {
            return deny(
                "cookie has no FC-0025 static_grants — fc-admission requires \
                 static declarations because it cannot execute authorize \
                 components from a guest context (see FC-0025 § Verifier \
                 semantics)"
                    .to_string(),
            );
        };

        // ─── 8. Project static_grants into wasmos:admission/capability ───
        //
        // Not a downcast — the grants were already in wasmos's language
        // because wasmos wrote the menu. Rich data (constraints,
        // expires_at, resource) was enforced during verify + is
        // preserved in the manifest fc-admission verified; the
        // wasmos:admission wire shape simply doesn't carry it. scope
        // stays None for MVP; a future revision may CBOR-encode the
        // full StaticGrant into scope if a wire consumer needs it.
        //
        // Intersection with request.requested_caps satisfies the
        // executor's cap-subset obligation (wasmos:admission/control.wit
        // § Executor obligations § 1) at admission-emission time —
        // the executor MUST re-enforce it, but emitting a pre-narrowed
        // set makes the log signal clearer.
        let caps: Vec<Capability> = static_grants
            .iter()
            .map(|(iface, _grant)| Capability {
                name: iface.canonical(),
                scope: None,
            })
            .filter(|c| {
                // FC-FV-03/05 seeded defect — plan §4 names "patch
                // fc-admission behind a cfg flag." Activated by a
                // bare `--cfg seeded_defect_cap_widening` build
                // flag (NOT a cargo feature; this is the plan's
                // literal cfg-flag form). When active, the cap-
                // subset filter is a no-op and every static_grants
                // cap flows through regardless of whether the
                // workload requested it, producing a provable
                // AUTH-002 violation the Level-1 adapter must
                // catch. See
                // `fc-admission-component-tests/tests/seeded_defect_wasm.rs`.
                // Build with:
                //   RUSTFLAGS="--cfg seeded_defect_cap_widening" \
                //     cargo component build --release
                #[cfg(seeded_defect_cap_widening)]
                {
                    let _ = c;
                    return true;
                }
                #[cfg(not(seeded_defect_cap_widening))]
                {
                    requested_contains(c, &request.requested_caps)
                }
            })
            .collect();

        Decision::Allow(caps)
    }
}

// ─── Helpers ────────────────────────────────────────────────────────────────

fn deny(reason: String) -> Decision {
    Decision::Deny(reason)
}

fn get_metadata<'a>(md: &'a [(String, String)], key: &str) -> Option<&'a str> {
    md.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// Parse a scheme-prefixed principal string per FC-0021 §Principal
/// scheme registry. Known multi-word schemes are recognised
/// explicitly; unknown schemes fall back to split-at-first-colon so
/// FC-0021's open scheme model is honoured.
fn parse_principal(s: &str) -> Result<Principal, String> {
    for prefix in ["did:web:", "did:key:"] {
        if let Some(v) = s.strip_prefix(prefix) {
            return Ok(Principal {
                scheme: prefix.trim_end_matches(':').to_string(),
                value: v.to_string(),
            });
        }
    }
    if let Some(v) = s.strip_prefix("spiffe://") {
        return Ok(Principal::spiffe(v.to_string()));
    }
    if let Some(v) = s.strip_prefix("opaque:") {
        return Ok(Principal::opaque(v.to_string()));
    }
    if let Some((scheme, value)) = s.split_once(':') {
        return Ok(Principal {
            scheme: scheme.to_string(),
            value: value.to_string(),
        });
    }
    Err(format!("principal `{}` has no scheme separator", s))
}

/// Map an algorithm identifier + raw key bytes into
/// `fc_signature::PublicKey`. Supports the elliptic-curve algorithms
/// out of the gate (Ed25519 / P-256 / P-384); RSA support is deferred
/// pending a CBOR decoder in this crate for the [modulus, exponent]
/// tuple encoding FC-0006 uses.
fn parse_public_key(algorithm: &str, key: &[u8]) -> Result<PublicKey, String> {
    match algorithm {
        "ed25519" => {
            let arr: [u8; 32] = key.try_into().map_err(|_| {
                format!(
                    "ed25519 key must be exactly 32 bytes, got {}",
                    key.len()
                )
            })?;
            Ok(PublicKey::Ed25519(arr))
        }
        "p256" => Ok(PublicKey::P256(key.to_vec())),
        "p384" => Ok(PublicKey::P384(key.to_vec())),
        "rsa-2048" | "rsa-3072" | "rsa-4096" => Err(format!(
            "algorithm `{}` not yet supported by fc-admission (RSA \
             decoding deferred to a follow-up)",
            algorithm
        )),
        other => Err(format!("unknown algorithm `{}`", other)),
    }
}

/// Match `pinned_digest` (`"<scheme>:<hex>"`) against a raw cookie
/// hex string. FC cookie ids are SHA-256 by construction; an operator
/// who writes a `blake3:` prefix simply fails to match, which is
/// fail-closed as intended.
fn digest_matches(pinned_digest: &str, cookie_id_hex: &str) -> bool {
    match pinned_digest.split_once(':') {
        Some((_scheme, hex)) => hex.eq_ignore_ascii_case(cookie_id_hex),
        None => false,
    }
}

/// Lower-case hex render of a 32-byte digest. No hex-crate dep — this
/// keeps the guest's dependency graph tight.
fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Match a capability against the executor-supplied requested set on
/// name equality. Scope is not compared — the request may omit scope
/// even when the cookie's declaration carries one.
fn requested_contains(cap: &Capability, requested: &[Capability]) -> bool {
    requested.iter().any(|r| r.name == cap.name)
}

fn describe_error_category(err: &trust_cfg::Error) -> &'static str {
    use trust_cfg::ErrorCategory as C;
    match err.category {
        C::NotFound => "not-found",
        C::AlreadyExists => "already-exists",
        C::PermissionDenied => "permission-denied",
        C::InvalidArgument => "invalid-argument",
        C::ResourceExhausted => "resource-exhausted",
        C::Io => "io",
        C::Unsupported => "unsupported",
        C::Internal => "internal",
    }
}

fn describe_fetch_error_category(err: &artifact::Error) -> &'static str {
    // host:artifact-fetch's Error is a type alias for
    // tegmentum:common/errors.error — the ErrorCategory enum lives
    // in the tegmentum:common namespace, not the artifact-fetch one.
    use bindings::tegmentum::common::errors::ErrorCategory as C;
    match err.category {
        C::NotFound => "not-found",
        C::AlreadyExists => "already-exists",
        C::PermissionDenied => "permission-denied",
        C::InvalidArgument => "invalid-argument",
        C::ResourceExhausted => "resource-exhausted",
        C::Io => "io",
        C::Unsupported => "unsupported",
        C::Internal => "internal",
    }
}

bindings::export!(Component with_types_in bindings);
