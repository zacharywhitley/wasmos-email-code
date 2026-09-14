//! The `Principal` axum extractor.
//!
//! Mirrors `passkey-server`'s `AuthedPrincipal` extractor shape so
//! `@vela/identity-passkeys` (PR 4) can wrap `passkey-server` thinly —
//! the passkey adapter mints a session, populates the extension the
//! session middleware also populates, and every downstream Vela route
//! reads the same shape from either provider.
//!
//! The extension the middleware installs is
//! [`crate::types::PrincipalRecord`] (mirroring the WIT record). This
//! extractor wraps it in [`Principal`] so `axum::extract::State` and
//! `Principal` don't accidentally collide in a handler signature.
//!
//! # Rejection shape
//!
//! `(StatusCode::UNAUTHORIZED, "no authenticated principal")`. Kept
//! deliberately plain — a JSON envelope is a downstream deployment's
//! choice, and the plain-text 401 is the safest default that also
//! stays browser-friendly.

use axum::extract::FromRequestParts;
use axum::http::{request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::types::PrincipalRecord;

/// The axum extractor. Reads the request extension the session
/// middleware ([`crate::session::session_mw`]) populated. Deref-into
/// the underlying record for handler-side convenience.
#[derive(Debug, Clone)]
pub struct Principal(pub PrincipalRecord);

impl std::ops::Deref for Principal {
    type Target = PrincipalRecord;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Optional variant — succeeds even when no principal is on the
/// request (returns `None`). Handlers that need to render a
/// public-vs-authenticated view take `Option<Principal>` in axum-style;
/// this extractor exists so routes can be terse about the "may or may
/// not be authenticated" case without mixing extractor rejections into
/// the response.
#[derive(Debug, Clone)]
pub struct MaybePrincipal(pub Option<PrincipalRecord>);

impl<S> FromRequestParts<S> for Principal
where
    S: Send + Sync,
{
    type Rejection = PrincipalRejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<PrincipalRecord>()
            .cloned()
            .map(Principal)
            .ok_or(PrincipalRejection)
    }
}

impl<S> FromRequestParts<S> for MaybePrincipal
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(MaybePrincipal(
            parts.extensions.get::<PrincipalRecord>().cloned(),
        ))
    }
}

/// The rejection returned when a `Principal` extractor is used on a
/// route the session middleware did not populate. `IntoResponse` emits
/// a plain-text 401.
#[derive(Debug)]
pub struct PrincipalRejection;

impl IntoResponse for PrincipalRejection {
    fn into_response(self) -> Response {
        (StatusCode::UNAUTHORIZED, "no authenticated principal").into_response()
    }
}
