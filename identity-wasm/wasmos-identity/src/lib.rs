//! WasmOS identity substrate.
//!
//! Re-exports the host-side mirrors from `iam-types` (matching the
//! `wasmos:identity/types` WIT contract at `../wit/types.wit`) and
//! surfaces the execution-scoped `identity()` accessor design §8 of
//! the WasmOS Identity & Authorization Substrate design requires.
//!
//! The accessor is backed by a tokio `task_local`, which composes
//! with async execution without leaking identity across task
//! boundaries. Callers scope an identity into a future via
//! [`with_identity`] and downstream code — including code inside
//! other spawned tasks that inherit the local — reads it via
//! [`identity`]. Ambient mutable global identity state is
//! deliberately avoided per the design's §8 invariant: propagation
//! is explicit in the runtime even where the caller-facing API is
//! ergonomic.

use std::future::Future;

pub use iam_types::AuthenticatedPrincipal;
pub use iam_types::*;

mod principal_from_jwt;
pub use principal_from_jwt::{principal_from_verified_jwt, PrincipalMappingError};

mod deployment_identity;
pub use deployment_identity::{DeploymentId, DeploymentIdentity, DeploymentIdentityError, NodeId};

tokio::task_local! {
    static CURRENT_IDENTITY: Option<AuthenticatedPrincipal>;
}

/// Return the authenticated identity attached to the current execution
/// context, if any.
///
/// Returns `None` when called outside any [`with_identity`] scope,
/// or when the scope was entered with `None`. This is a synchronous
/// accessor; the scope wrapper is async.
///
/// Guest-side callers reach the same information through the
/// `wasmos:identity/directory` WIT surface (not this accessor).
pub fn identity() -> Option<AuthenticatedPrincipal> {
    CURRENT_IDENTITY
        .try_with(|slot| slot.clone())
        .ok()
        .flatten()
}

/// Run `future` with `principal` set as the current execution's
/// authenticated identity. Nested calls shadow the outer scope for
/// the duration of the inner future.
///
/// The identity is stored in a tokio `task_local`, so it propagates
/// into tasks spawned from within the scope but does not escape
/// back to callers of the surrounding task.
pub async fn with_identity<F, T>(principal: Option<AuthenticatedPrincipal>, future: F) -> T
where
    F: Future<Output = T>,
{
    CURRENT_IDENTITY.scope(principal, future).await
}
