//! Campaign IX Slice 3 · W1 — thin generic adapter mapping a
//! [`wasmos_oidc::VerifiedJwt`] into an
//! [`iam_types::AuthenticatedPrincipal`].
//!
//! ## Sealed invariant this adapter establishes (user-verbatim)
//!
//! > A Cobalt `Principal` can only emerge downstream of cryptographic
//! > token verification.
//!
//! The adapter accepts `&VerifiedJwt` (not a raw JWT string). Without
//! a `VerifiedJwt` in hand, a caller cannot produce a Principal
//! through this surface. The sealed Slice-3 directive: *"The adapter
//! should accept verified claims, not a raw JWT, so nobody can
//! accidentally turn decoding into authentication."*
//!
//! ## Scope boundary
//!
//! Pure. No healthcare semantics. No SMART. No scope parsing. No
//! administrator binding. The `authorities` field on the returned
//! `AuthenticatedPrincipal` stays empty — Cobalt composes SMART
//! scopes on top of the generic Principal separately (Cobalt-specific
//! layer, see Slice-3 design C2).

use iam_types::{
    AuthenticatedPrincipal, AuthenticationContext, Claim, Evidence, Principal, PrincipalKind,
};
use serde::{Deserialize, Serialize};
use wasmos_oidc::VerifiedJwt;

/// Errors that can arise mapping a `VerifiedJwt` to an
/// `AuthenticatedPrincipal`.
///
/// Deliberately narrow — the two required OIDC claims (`sub`, `iss`)
/// are what a Principal and its Evidence can't be constructed
/// without. Everything else is best-effort / optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrincipalMappingError {
    /// The verified claims payload has no `sub` claim or `sub` is not
    /// a string. Without `sub` there is no `PrincipalId` to populate.
    MissingSub,
    /// The verified claims payload has no `iss` claim or `iss` is not
    /// a string. Without `iss` the `AuthenticationContext.provider`
    /// and `Evidence.issuer` cannot be grounded in a real IdP identity.
    MissingIss,
}

impl std::fmt::Display for PrincipalMappingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrincipalMappingError::MissingSub => write!(f, "verified JWT has no `sub` claim"),
            PrincipalMappingError::MissingIss => write!(f, "verified JWT has no `iss` claim"),
        }
    }
}

impl std::error::Error for PrincipalMappingError {}

/// Map a verified JWT to the generic
/// [`iam_types::AuthenticatedPrincipal`] shape.
///
/// Required claims: `sub`, `iss`. Everything else is best-effort.
///
/// The returned `AuthenticatedPrincipal` has `authorities: vec![]` —
/// consumers that need SMART scopes / RBAC roles / healthcare-specific
/// authority bags compose those separately on top of this value. See
/// Slice-3 design C2: Cobalt wraps `AuthenticatedPrincipal` in its
/// own `CobaltPrincipal { authenticated, smart }`.
///
/// Default kind is [`PrincipalKind::External`] — the generic adapter
/// cannot know whether the IdP is minting a human, service, or
/// workload token. Downstream layers that have IdP-specific knowledge
/// MAY override `principal.kind` after the fact.
pub fn principal_from_verified_jwt(
    jwt: &VerifiedJwt,
) -> Result<AuthenticatedPrincipal, PrincipalMappingError> {
    let claims = &jwt.claims;

    let sub = claims
        .get("sub")
        .and_then(|v| v.as_str())
        .ok_or(PrincipalMappingError::MissingSub)?
        .to_string();
    let iss = claims
        .get("iss")
        .and_then(|v| v.as_str())
        .ok_or(PrincipalMappingError::MissingIss)?
        .to_string();

    let display_name = claims
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let methods: Vec<String> = claims
        .get("amr")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let assurance_level = claims
        .get("acr")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let auth_time = claims.get("auth_time").and_then(|v| v.as_u64());
    let iat = claims.get("iat").and_then(|v| v.as_u64());
    let exp = claims.get("exp").and_then(|v| v.as_u64());
    let jti = claims
        .get("jti")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    // Prefer `auth_time` if provided (OIDC: when the user actually
    // authenticated), else fall back to `iat` (when the token was
    // minted). If neither is present, 0 — the token was accepted by
    // verify_jwt without temporal evidence, which is unusual but not
    // the adapter's problem to adjudicate.
    let authenticated_at = auth_time.or(iat).unwrap_or(0);

    let principal = Principal {
        id: sub.clone(),
        kind: PrincipalKind::External,
        display_name,
        attributes: Vec::new(),
    };

    let authn = AuthenticationContext {
        provider: iss.clone(),
        methods,
        assurance_level,
        authenticated_at,
    };

    // Flatten the top-level claims object into typed `Claim` entries.
    // Nested objects/arrays are serialized back to JSON strings so
    // nothing is silently dropped; consumers that want structure can
    // re-parse. The adapter does NOT populate `authorities` from any
    // claim — that's the composition layer's job (sealed boundary).
    let claim_list: Vec<Claim> = if let Some(obj) = claims.as_object() {
        obj.iter()
            .map(|(k, v)| Claim {
                name: k.clone(),
                values: claim_values(v),
            })
            .collect()
    } else {
        Vec::new()
    };

    let evidence = Evidence {
        issuer: iss,
        subject: sub,
        issued_at: iat,
        expires_at: exp,
        credential_kind: Some("jwt".to_string()),
        evidence_id: jti,
    };

    Ok(AuthenticatedPrincipal {
        principal,
        authn,
        claims: claim_list,
        authorities: Vec::new(),
        evidence: vec![evidence],
    })
}

/// Flatten a claim value into a `Vec<String>` preserving multi-value
/// semantics. Strings → single-element Vec; arrays → each element
/// stringified; numbers/booleans → to_string; objects → JSON-encoded.
fn claim_values(v: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(arr) => arr
            .iter()
            .map(|elem| match elem {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Value::Null => Vec::new(),
        other => vec![other.to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_oidc::JwtHeader;

    fn verified_with(claims: serde_json::Value) -> VerifiedJwt {
        VerifiedJwt {
            header: JwtHeader {
                alg: "EdDSA".to_string(),
                kid: Some("k1".to_string()),
                typ: Some("JWT".to_string()),
            },
            claims,
            kid: Some("k1".to_string()),
        }
    }

    #[test]
    fn happy_path_populates_all_required_fields() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice-id-42",
            "aud": "cobalt",
            "iat": 1_700_000_000u64,
            "exp": 1_700_003_600u64,
            "jti": "abc-123",
            "name": "Alice Example",
            "amr": ["pwd", "mfa"],
            "acr": "aal2",
            "auth_time": 1_699_999_900u64,
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();

        assert_eq!(p.principal.id, "alice-id-42");
        assert_eq!(p.principal.kind, PrincipalKind::External);
        assert_eq!(p.principal.display_name.as_deref(), Some("Alice Example"));
        assert!(p.principal.attributes.is_empty());

        assert_eq!(p.authn.provider, "https://idp.example");
        assert_eq!(p.authn.methods, vec!["pwd".to_string(), "mfa".to_string()]);
        assert_eq!(p.authn.assurance_level.as_deref(), Some("aal2"));
        assert_eq!(p.authn.authenticated_at, 1_699_999_900);

        assert_eq!(p.authorities, Vec::new(), "authorities MUST stay empty");

        assert_eq!(p.evidence.len(), 1);
        let ev = &p.evidence[0];
        assert_eq!(ev.issuer, "https://idp.example");
        assert_eq!(ev.subject, "alice-id-42");
        assert_eq!(ev.issued_at, Some(1_700_000_000));
        assert_eq!(ev.expires_at, Some(1_700_003_600));
        assert_eq!(ev.credential_kind.as_deref(), Some("jwt"));
        assert_eq!(ev.evidence_id.as_deref(), Some("abc-123"));
    }

    #[test]
    fn missing_sub_rejects() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "aud": "cobalt",
        }));
        let err = principal_from_verified_jwt(&jwt).unwrap_err();
        assert_eq!(err, PrincipalMappingError::MissingSub);
    }

    #[test]
    fn missing_iss_rejects() {
        let jwt = verified_with(serde_json::json!({
            "sub": "alice",
            "aud": "cobalt",
        }));
        let err = principal_from_verified_jwt(&jwt).unwrap_err();
        assert_eq!(err, PrincipalMappingError::MissingIss);
    }

    #[test]
    fn authorities_stays_empty_even_when_claims_contain_scope() {
        // The adapter MUST NOT lift SMART scopes / role names /
        // group names into `authorities`. Composition is the
        // caller's job. If this ever regresses, Cobalt would start
        // getting authority information through a surface that was
        // sealed not to carry it.
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice",
            "scope": "patient/*.read launch/patient openid",
            "roles": ["clinician", "administrator"],
            "groups": ["onc", "icu"],
            "aal": "aal2",
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();
        assert!(
            p.authorities.is_empty(),
            "authorities MUST stay empty regardless of claims content"
        );
        // Claims DO carry the raw values forward for downstream
        // composition — the data isn't lost, just not interpreted.
        let has_scope = p.claims.iter().any(|c| c.name == "scope");
        let has_roles = p.claims.iter().any(|c| c.name == "roles");
        assert!(has_scope && has_roles, "claims round-trip the raw values");
    }

    #[test]
    fn authn_authenticated_at_falls_back_to_iat() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice",
            "iat": 1_700_000_000u64,
            // no auth_time
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();
        assert_eq!(p.authn.authenticated_at, 1_700_000_000);
    }

    #[test]
    fn authn_authenticated_at_zero_when_neither_present() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice",
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();
        assert_eq!(p.authn.authenticated_at, 0);
    }

    #[test]
    fn evidence_jti_optional() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice",
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();
        assert!(p.evidence[0].evidence_id.is_none());
        assert_eq!(p.evidence[0].credential_kind.as_deref(), Some("jwt"));
    }

    #[test]
    fn amr_missing_yields_empty_methods() {
        let jwt = verified_with(serde_json::json!({
            "iss": "https://idp.example",
            "sub": "alice",
        }));
        let p = principal_from_verified_jwt(&jwt).unwrap();
        assert!(p.authn.methods.is_empty());
    }

    #[test]
    fn claim_values_flatten_strings_arrays_scalars() {
        use serde_json::json;
        assert_eq!(claim_values(&json!("x")), vec!["x".to_string()]);
        assert_eq!(
            claim_values(&json!(["a", "b"])),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(claim_values(&json!(42)), vec!["42".to_string()]);
        assert_eq!(claim_values(&json!(true)), vec!["true".to_string()]);
        assert_eq!(claim_values(&json!(null)), Vec::<String>::new());
    }
}
