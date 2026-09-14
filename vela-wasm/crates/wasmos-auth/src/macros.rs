//! The [`require!`] macro + supporting async check helper.
//!
//! # Shape
//!
//! ```ignore
//! use wasmos_auth::{require, Principal, SharedAuth};
//! use axum::extract::{Extension, Path};
//!
//! async fn read_document(
//!     principal: Principal,
//!     Extension(auth): Extension<SharedAuth>,
//!     Path(doc_id): Path<String>,
//! ) -> Result<String, axum::response::Response> {
//!     require!(auth, principal, "document.read", &doc_id);
//!     Ok(format!("document {doc_id} contents"))
//! }
//! ```
//!
//! Under the hood the macro expands to a call to
//! [`check_capability`] and short-circuits the handler with an
//! `axum::response::Response` on `Effect::Deny` or an
//! [`crate::types::AuthorizationError`]. The response shape is a
//! plain-text 403 (`"authorization denied: <reason>"`) or 500
//! (`"authorization provider error"`) — a downstream deployment that
//! wants JSON envelopes wraps the check helper directly.
//!
//! # Why a `macro_rules!` gate, not an attribute macro
//!
//! Attribute macros (`#[require("document.read", doc_id)]`) require a
//! proc-macro crate and a syn/quote dep; the declarative macro
//! integrates cleanly into any axum handler body and keeps the
//! Phase-1 crate proc-macro-free. When D-017's declarative policy
//! grammar lands, that grammar's parser CAN emit `require!` calls; the
//! attribute-macro upgrade path is open.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::provider::SharedAuth;
use crate::types::{AuthorizationRequest, Effect, PrincipalRecord};

/// The `require!` macro. See module doc.
///
/// Invocations:
///
/// - `require!(auth, principal, action, resource)` — bare check.
/// - `require!(auth, principal, action, resource, ctx)` — with context
///   entries (`Vec<ContextEntry>` or anything that implements
///   `IntoIterator<Item = ContextEntry>`).
#[macro_export]
macro_rules! require {
    ($auth:expr, $principal:expr, $action:expr, $resource:expr $(,)?) => {{
        match $crate::macros::check_capability(
            &$auth,
            &$principal,
            $action,
            $resource,
            ::std::vec::Vec::new(),
        )
        .await
        {
            ::std::result::Result::Ok(()) => {}
            ::std::result::Result::Err(rejection) => return rejection.into(),
        }
    }};
    ($auth:expr, $principal:expr, $action:expr, $resource:expr, $ctx:expr $(,)?) => {{
        match $crate::macros::check_capability(
            &$auth,
            &$principal,
            $action,
            $resource,
            $ctx,
        )
        .await
        {
            ::std::result::Result::Ok(()) => {}
            ::std::result::Result::Err(rejection) => return rejection.into(),
        }
    }};
}

/// The async check helper the macro expands to. Public so a caller who
/// wants a different rejection shape (JSON envelope, HTMX
/// out-of-band swap, …) can drive the check directly.
///
/// - Runs [`crate::provider::RuntimeAuth::authorize`] on the current
///   provider.
/// - `Effect::Allow` → `Ok(())`.
/// - `Effect::Deny` → `Err(RequireRejection::Denied(reason))`.
/// - `AuthorizationError` → `Err(RequireRejection::ProviderError(err))`.
///
/// Constant-error mapping keeps the response shape uniform across
/// every provider.
pub async fn check_capability<A, R, I>(
    auth: &SharedAuth,
    principal: &PrincipalRecord,
    action: A,
    resource: R,
    context: I,
) -> Result<(), RequireRejection>
where
    A: Into<std::sync::Arc<str>>,
    R: Into<std::sync::Arc<str>>,
    I: IntoIterator<Item = crate::types::ContextEntry>,
{
    let mut req = AuthorizationRequest::new(principal.clone(), action, resource);
    req.context = context.into_iter().collect();
    match auth.authorize(req).await {
        Ok(decision) => match decision.effect {
            Effect::Allow => Ok(()),
            Effect::Deny => Err(RequireRejection::Denied {
                policy: decision.policy.to_string(),
                reason: decision.reason.to_string(),
            }),
        },
        Err(e) => Err(RequireRejection::ProviderError(e.to_string())),
    }
}

/// The rejection the macro short-circuits with. `IntoResponse` emits
/// a plain-text response with the appropriate status.
#[derive(Debug, Clone)]
pub enum RequireRejection {
    Denied { policy: String, reason: String },
    ProviderError(String),
}

impl IntoResponse for RequireRejection {
    fn into_response(self) -> Response {
        match self {
            RequireRejection::Denied { policy, reason } => (
                StatusCode::FORBIDDEN,
                format!("authorization denied ({policy}): {reason}"),
            )
                .into_response(),
            RequireRejection::ProviderError(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("authorization provider error: {e}"),
            )
                .into_response(),
        }
    }
}

// The macro is a public export; provide conversion into `Response` so
// the `return rejection.into()` in the macro expansion works from any
// handler whose return type is `Response` or `Result<T, Response>`.
impl From<RequireRejection> for Response {
    fn from(r: RequireRejection) -> Self {
        r.into_response()
    }
}

impl<T> From<RequireRejection> for Result<T, Response> {
    fn from(r: RequireRejection) -> Self {
        Err(r.into_response())
    }
}
