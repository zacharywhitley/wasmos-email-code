//! `passkey_server::Principal` -> `wasmos_auth::PrincipalRecord` projection.
//!
//! See the crate module docstring for the mapping table this file
//! implements. Two entry points:
//!
//! * [`principal_to_record`] — free function; issuer is the bare
//!   `"passkeys"` string (no RP context). Powers the
//!   `From<passkey_server::Principal>` impl this module provides.
//! * [`project_principal`] — takes an explicit `rp_id`; issuer becomes
//!   `"passkeys:{rp_id}"`. Callers holding a
//!   [`crate::PasskeyAdapter`] go through
//!   [`crate::PasskeyAdapter::project`] which forwards here.
//!
//! Both entry points are pure functions on their inputs — no I/O, no
//! implicit clock reads.
//!
//! # Why the issuer split matters
//!
//! The WIT `principal` doc-comment says `id` is unique within `issuer`
//! but not globally. Two distinct Vela deployments running the same
//! passkey-server release can produce colliding `principal.id`s
//! (identical usernames); the `(issuer, id)` pair disambiguates them
//! only if `issuer` encodes deployment-scoped context. `"passkeys:{rp_id}"`
//! is that scoping — the RP id is the deployment's WebAuthn identity,
//! so two deployments necessarily have different `rp_id`s and thus
//! different issuers even for a shared username.

use std::sync::Arc;

use passkey_server::Principal as PasskeyPrincipal;
use wasmos_auth::{PrincipalClaim, PrincipalKind, PrincipalRecord};

/// Prefix stamped onto every issuer this adapter produces. The
/// `From<passkey_server::Principal>` context-free path emits just the
/// prefix; [`project_principal`] appends `":{rp_id}"`.
pub const PASSKEY_ISSUER_PREFIX: &str = "passkeys";

/// Claim URI for the base64url-encoded WebAuthn credential id.
const CLAIM_CREDENTIAL_ID: &str = "credential_id";

/// Claim URI for the session expiry (unix-epoch milliseconds, decimal).
const CLAIM_SESSION_EXPIRES_AT_MS: &str = "session_expires_at_ms";

/// Prefix stamped on any free-form claim carried through from the
/// passkey-server side's `Principal.claims` bag. Keeps the passkey
/// namespace separate from the two well-known keys above and from
/// claims a peer identity provider (OIDC, SAML) may attach.
const CLAIM_PASSTHROUGH_PREFIX: &str = "passkeys:";

/// Project a `passkey_server::Principal` onto a
/// [`wasmos_auth::PrincipalRecord`] without RP context — `issuer` is
/// the bare [`PASSKEY_ISSUER_PREFIX`].
///
/// Powers `From<passkey_server::Principal>`. Callers holding an
/// [`crate::PasskeyAdapter`] use [`project_principal`] instead.
#[must_use]
pub fn principal_to_record(p: PasskeyPrincipal) -> PrincipalRecord {
    build_record(p, PASSKEY_ISSUER_PREFIX.to_owned())
}

/// Project a `passkey_server::Principal` with the adapter's
/// configured `rp_id` stamped into the issuer as
/// `"passkeys:{rp_id}"`. Prefer this over
/// [`principal_to_record`] when RP context is available.
#[must_use]
pub fn project_principal(p: PasskeyPrincipal, rp_id: &str) -> PrincipalRecord {
    build_record(p, format!("{PASSKEY_ISSUER_PREFIX}:{rp_id}"))
}

fn build_record(p: PasskeyPrincipal, issuer: String) -> PrincipalRecord {
    let mut claims: Vec<PrincipalClaim> = Vec::new();
    if let Some(cred) = p.credential_id.as_deref() {
        claims.push(PrincipalClaim {
            uri: Arc::from(CLAIM_CREDENTIAL_ID),
            value: Arc::from(cred),
        });
    }
    claims.push(PrincipalClaim {
        uri: Arc::from(CLAIM_SESSION_EXPIRES_AT_MS),
        value: Arc::from(p.expires_at_ms.to_string().as_str()),
    });
    // Fold any free-form passkey-server claims through under the
    // "passkeys:" prefix so they don't collide with the two well-known
    // keys above (nor with a peer provider's claims). Iteration order
    // is `BTreeMap`'s natural sort, so the resulting `Vec` is
    // deterministic.
    for (k, v) in &p.claims {
        claims.push(PrincipalClaim {
            uri: Arc::from(format!("{CLAIM_PASSTHROUGH_PREFIX}{k}")),
            value: Arc::from(v.as_str()),
        });
    }
    PrincipalRecord {
        id: Arc::from(p.id.as_str()),
        kind: PrincipalKind::HumanUser,
        issuer: Arc::from(issuer),
        claims: Some(claims),
    }
}

/// Newtype wrapper carrying a projected [`PrincipalRecord`].
///
/// Exists to sidestep the orphan rule: `impl From<PasskeyPrincipal>
/// for PrincipalRecord` is refused because both sides are foreign
/// types. Wrapping the destination in a newtype owned by this crate
/// lets the `From` impl live where it belongs — in the adapter — so
/// callers can write `let rec: PasskeyProjection = principal.into()`
/// and pull the underlying record out via `rec.0` or [`Deref`].
///
/// The context-free variant (bare `"passkeys"` issuer). Prefer
/// [`project_principal`] or [`crate::PasskeyAdapter::project`] when
/// RP context is available — those stamp the RP id into the issuer
/// per the WIT interface's uniqueness guidance.
#[derive(Debug, Clone)]
pub struct PasskeyProjection(pub PrincipalRecord);

impl std::ops::Deref for PasskeyProjection {
    type Target = PrincipalRecord;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<PasskeyPrincipal> for PasskeyProjection {
    fn from(p: PasskeyPrincipal) -> Self {
        Self(principal_to_record(p))
    }
}

impl From<PasskeyProjection> for PrincipalRecord {
    fn from(w: PasskeyProjection) -> Self {
        w.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use passkey_server::{PrincipalId, SessionId};

    fn sample_principal() -> PasskeyPrincipal {
        PasskeyPrincipal {
            id: PrincipalId::new("alice"),
            session_id: SessionId::new("sess-1"),
            expires_at_ms: 1_700_000_000_000,
            credential_id: Some("QUFB".to_owned()), // b64url("AAA")
            claims: {
                let mut m = std::collections::BTreeMap::new();
                m.insert("tenant".to_owned(), "acme".to_owned());
                m.insert("role".to_owned(), "editor".to_owned());
                m
            },
        }
    }

    #[test]
    fn context_free_from_uses_bare_prefix() {
        let rec: PrincipalRecord = PasskeyProjection::from(sample_principal()).into();
        assert_eq!(&*rec.issuer, "passkeys");
        assert_eq!(&*rec.id, "alice");
        assert_eq!(rec.kind, PrincipalKind::HumanUser);
    }

    #[test]
    fn rp_scoped_projection_stamps_the_id() {
        let rec = project_principal(sample_principal(), "vela.dev");
        assert_eq!(&*rec.issuer, "passkeys:vela.dev");
    }

    #[test]
    fn claims_carry_credential_id_and_expiry() {
        let rec: PrincipalRecord = PasskeyProjection::from(sample_principal()).into();
        let claims = rec.claims.expect("claims populated");
        // credential_id first (the one that opt-outs when None).
        let cred = claims
            .iter()
            .find(|c| &*c.uri == "credential_id")
            .expect("credential_id claim present");
        assert_eq!(&*cred.value, "QUFB");
        // Session expiry as decimal string.
        let exp = claims
            .iter()
            .find(|c| &*c.uri == "session_expires_at_ms")
            .expect("session_expires_at_ms claim present");
        assert_eq!(&*exp.value, "1700000000000");
    }

    #[test]
    fn passkey_claims_get_prefixed_uris() {
        let rec: PrincipalRecord = PasskeyProjection::from(sample_principal()).into();
        let claims = rec.claims.expect("claims populated");
        let uris: Vec<&str> = claims.iter().map(|c| &*c.uri).collect();
        assert!(uris.iter().any(|u| *u == "passkeys:tenant"));
        assert!(uris.iter().any(|u| *u == "passkeys:role"));
    }

    #[test]
    fn missing_credential_id_omits_the_claim() {
        let mut p = sample_principal();
        p.credential_id = None;
        let rec: PrincipalRecord = PasskeyProjection::from(p).into();
        let claims = rec.claims.expect("claims populated (still has expiry)");
        assert!(claims.iter().all(|c| &*c.uri != "credential_id"));
        // Expiry still there.
        assert!(claims.iter().any(|c| &*c.uri == "session_expires_at_ms"));
    }

    #[test]
    fn empty_passkey_claims_bag_still_yields_the_two_wellknown_claims() {
        let mut p = sample_principal();
        p.claims.clear();
        let rec: PrincipalRecord = PasskeyProjection::from(p).into();
        let claims = rec.claims.expect("claims populated");
        assert_eq!(claims.len(), 2);
    }
}
