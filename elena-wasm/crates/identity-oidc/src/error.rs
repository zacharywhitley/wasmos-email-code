//! Errors surfaced by the OIDC flow.
//!
//! Split from [`wasmos_auth::AuthError`] because the OIDC-specific
//! failure modes (discovery unreachable, JWKS refresh failed, id_token
//! signature invalid, state cookie mismatch) are richer than the
//! provider-neutral WIT variants. The `IntoResponse` impl maps to a
//! plain-text 4xx/5xx suitable for a browser-facing route; a
//! deployment that wants a JSON envelope wraps the callback handler.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("oidc({kind}): {message}")]
    Kinded { kind: OidcErrorKind, message: String },
}

/// A stable machine-readable tag for the failure mode. Callers that
/// want to render a diagnostic branch on this rather than parsing the
/// human-readable `message`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcErrorKind {
    /// The named provider isn't registered.
    UnknownProvider,
    /// Discovery document fetch / parse failed.
    Discovery,
    /// JWKS fetch / parse failed.
    Jwks,
    /// The `state` cookie didn't match the callback's `state` param —
    /// possible CSRF or cross-user session bleed.
    StateMismatch,
    /// The state cookie was missing on the callback.
    StateMissing,
    /// The callback carried an `error` query parameter — the OP
    /// refused the request. Message quotes `error` and `error_description`.
    OpError,
    /// Token endpoint returned a non-2xx or malformed response.
    TokenExchange,
    /// The `id_token` failed signature verification.
    Signature,
    /// The `id_token` verified but a required claim (iss, aud, exp,
    /// nonce, ...) was missing or wrong.
    ClaimValidation,
    /// The id_token verified but the `kid` in the header matched no
    /// key in the JWKS.
    UnknownKid,
    /// The id_token verified but the `alg` in the header names an
    /// algorithm this crate does not support (we honor the RustCrypto
    /// set: HS256/384/512, RS256, ES256, EdDSA — see `jwt-wasm/README.md`).
    UnsupportedAlg,
    /// Session mint failed (session store unavailable).
    SessionMint,
    /// Something else the provider adapter surfaced.
    Internal,
}

impl std::fmt::Display for OidcErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::UnknownProvider => "unknown-provider",
            Self::Discovery => "discovery",
            Self::Jwks => "jwks",
            Self::StateMismatch => "state-mismatch",
            Self::StateMissing => "state-missing",
            Self::OpError => "op-error",
            Self::TokenExchange => "token-exchange",
            Self::Signature => "signature",
            Self::ClaimValidation => "claim-validation",
            Self::UnknownKid => "unknown-kid",
            Self::UnsupportedAlg => "unsupported-alg",
            Self::SessionMint => "session-mint",
            Self::Internal => "internal",
        };
        f.write_str(s)
    }
}

impl OidcError {
    #[must_use]
    pub fn new(kind: OidcErrorKind, message: impl Into<String>) -> Self {
        Self::Kinded { kind, message: message.into() }
    }

    #[must_use]
    pub fn kind(&self) -> OidcErrorKind {
        match self {
            Self::Kinded { kind, .. } => *kind,
        }
    }

    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self.kind() {
            OidcErrorKind::UnknownProvider
            | OidcErrorKind::StateMissing
            | OidcErrorKind::StateMismatch
            | OidcErrorKind::OpError
            | OidcErrorKind::Signature
            | OidcErrorKind::ClaimValidation
            | OidcErrorKind::UnknownKid
            | OidcErrorKind::UnsupportedAlg => StatusCode::BAD_REQUEST,
            OidcErrorKind::Discovery
            | OidcErrorKind::Jwks
            | OidcErrorKind::TokenExchange => StatusCode::BAD_GATEWAY,
            OidcErrorKind::SessionMint | OidcErrorKind::Internal => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }
}

impl IntoResponse for OidcError {
    fn into_response(self) -> Response {
        (self.status(), self.to_string()).into_response()
    }
}
