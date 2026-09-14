//! `SsoSession` → [`wasmos_auth::PrincipalRecord`] mapping.
//!
//! This is the join point where SAML data becomes the shape every
//! Vela handler + provider sees. Per D-016 §"Authority is separate
//! from identity profile data" the mapping is deliberately narrow:
//!
//! - `id`     ← the SAML `NameID` value
//! - `kind`   ← [`PrincipalKind::HumanUser`]
//!   (enterprise SSO is only ever wired for real users; a service
//!   principal via SAML would use a different provider profile.)
//! - `issuer` ← `format!("saml:{}", idp_entity_id)`
//! - `claims` ← attribute statements filtered through the Phase-1
//!   allowlist below. Unknown attributes are dropped rather than
//!   surfaced — the whole point of the identity/authority split is
//!   that identity providers do NOT get to smuggle authority via
//!   arbitrary claim keys.
//!
//! # Phase-1 attribute allowlist
//!
//! `email` — mapped to the Vela claim URI
//! `https://schemas.vela.dev/email`. Also covers the common IdP
//! spellings (`mail`, `emailAddress`, and the OASIS legacy URI
//! `urn:oid:0.9.2342.19200300.100.1.3`).
//!
//! `display_name` — mapped to `https://schemas.vela.dev/display_name`.
//! Covers `displayName`, `cn`, and the OASIS `urn:oid:2.16.840.1.113730.3.1.241`.
//!
//! `groups` — mapped to `https://schemas.vela.dev/groups`. One
//! `PrincipalClaim` per group value the assertion emits (SAML permits
//! multi-valued attribute statements); the claim value is the raw
//! group string.
//!
//! Anything outside this list is dropped. Extending the allowlist is
//! deliberately a follow-up PR: adding `role`, `department`, `manager`,
//! etc. wants an audit review to confirm each new claim doesn't leak
//! authority-shaped data into the identity boundary.

use std::sync::Arc;

use saml_rs::SsoSession;
use wasmos_auth::{PrincipalClaim, PrincipalKind, PrincipalRecord};

/// Vela claim URIs. Kept `pub(crate)` so the tests can assert against
/// them without exposing the mapping table to downstream code.
pub(crate) mod claim_uris {
    pub const EMAIL: &str = "https://schemas.vela.dev/email";
    pub const DISPLAY_NAME: &str = "https://schemas.vela.dev/display_name";
    pub const GROUPS: &str = "https://schemas.vela.dev/groups";
}

/// Convert a verified [`SsoSession`] to a [`PrincipalRecord`] under
/// the Phase-1 allowlist. The caller has already run the assertion
/// through `saml-rs`'s validation pipeline; this fn is a mapping only.
///
/// `idp_entity_id_override` lets a caller pass the entity id
/// separately (typically from the `SamlProvider` — the source of
/// truth) so the mapping doesn't lean on the session's issuer view of
/// itself.
#[must_use]
pub fn principal_from_sso_session(
    session: &SsoSession,
    idp_entity_id_override: Option<&str>,
) -> PrincipalRecord {
    let id = session.name_id().value().to_string();
    let idp_entity_id = idp_entity_id_override
        .unwrap_or_else(|| session.issuer().as_str())
        .to_string();
    let issuer = format!("saml:{idp_entity_id}");

    let claims = translate_attributes(session);

    PrincipalRecord {
        id: Arc::from(id),
        kind: PrincipalKind::HumanUser,
        issuer: Arc::from(issuer),
        claims: Some(claims),
    }
}

/// Filter SAML attribute statements through the Phase-1 allowlist,
/// projecting into Vela claim URIs. See file-level docs for the
/// allowlist and rationale.
fn translate_attributes(session: &SsoSession) -> Vec<PrincipalClaim> {
    let mut out = Vec::new();
    for attr in session.attributes().as_slice() {
        let name = attr.name();
        let target_uri = map_attribute_name(name);
        let Some(uri) = target_uri else { continue };
        for value in attr.values() {
            out.push(PrincipalClaim {
                uri: Arc::from(uri),
                value: Arc::from(value.as_str()),
            });
        }
    }
    out
}

/// Map an IdP-emitted attribute name to a Vela claim URI. Recognises
/// the spellings the four biggest enterprise IdPs (Okta, Azure AD,
/// PingID, Google) use for the three Phase-1 launch attributes. `None`
/// = drop the attribute (identity/authority split — see file-level
/// docs).
fn map_attribute_name(name: &str) -> Option<&'static str> {
    // Case-insensitive match on the local name; SAML attribute names
    // are typically full URIs in enterprise IdPs but shorten to
    // `email` / `groups` / `displayName` in test fixtures.
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        // email
        "email"
        | "mail"
        | "emailaddress"
        | "urn:oid:0.9.2342.19200300.100.1.3"
        | "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress" => {
            Some(claim_uris::EMAIL)
        }
        // display name
        "displayname"
        | "display_name"
        | "cn"
        | "urn:oid:2.16.840.1.113730.3.1.241"
        | "http://schemas.microsoft.com/identity/claims/displayname" => {
            Some(claim_uris::DISPLAY_NAME)
        }
        // groups
        "groups"
        | "memberof"
        | "http://schemas.xmlsoap.org/claims/group"
        | "http://schemas.microsoft.com/ws/2008/06/identity/claims/groups" => {
            Some(claim_uris::GROUPS)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_attribute_recognises_email_spellings() {
        assert_eq!(map_attribute_name("email"), Some(claim_uris::EMAIL));
        assert_eq!(map_attribute_name("Mail"), Some(claim_uris::EMAIL));
        assert_eq!(map_attribute_name("EmailAddress"), Some(claim_uris::EMAIL));
        assert_eq!(
            map_attribute_name("urn:oid:0.9.2342.19200300.100.1.3"),
            Some(claim_uris::EMAIL)
        );
    }

    #[test]
    fn map_attribute_drops_unknown() {
        // The whole point of the allowlist — an IdP that sends
        // `role=admin` cannot smuggle authority into identity claims.
        assert_eq!(map_attribute_name("role"), None);
        assert_eq!(map_attribute_name("department"), None);
        assert_eq!(map_attribute_name("manager"), None);
    }
}
