//! Resource profile abstraction — the runtime-agnostic contract every
//! continuity-capable resource kind (KV, file, timer, HTTP request, DB session,
//! GPU context) implements.
//!
//! A substrate calls into a [`ResourceProfile`] during freeze to turn a live
//! resource into portable [`ResourceState`], during restore to rebind that
//! state on the destination, and during reconciliation to decide the outcome
//! of effects whose source-side status was in-flight or indeterminate.
//!
//! The trait is deliberately synchronous. Async lands with the transport
//! layer in a later phase; a synchronous surface here keeps the semantic
//! model callable from tests and from non-async substrates.

use std::collections::HashMap;
use std::sync::Arc;

use thiserror::Error;

use crate::audit::ReconciliationOutcome;
use crate::lifecycle::RestoreContext;
use crate::state::{CapabilityRequirement, EffectState, ResourceState};

/// Runtime-agnostic contract for one kind of continuity-capable resource.
///
/// Implementors are held in a [`ProfileRegistry`] keyed by [`name`](Self::name).
/// The same profile name must resolve to semantically compatible
/// implementations on the source and the destination — the name is the only
/// coupling between the two sides.
pub trait ResourceProfile {
    /// Stable profile name — matches [`ResourceState::profile`] and
    /// [`EffectState::profile`]. Must be identical across source and
    /// destination.
    fn name(&self) -> &str;

    /// Snapshot a resource identified by its portable logical id into a
    /// [`ResourceState`] suitable for placement in a
    /// [`ContinuityEnvelope`](crate::envelope::ContinuityEnvelope). Called
    /// once per resource during freeze, after the workload is at a safe
    /// point.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError>;

    /// Rebind a resource on the destination. Given the [`ResourceState`] the
    /// envelope carried and the destination context, either succeed (the
    /// resource is now usable at the destination) or fail typed.
    fn restore_resource(
        &self,
        state: &ResourceState,
        ctx: &RestoreContext,
    ) -> Result<(), ProfileError>;

    /// Reconcile an effect whose source-side status was
    /// [`InFlight`](crate::state::EffectStatus::InFlight) or
    /// [`Indeterminate`](crate::state::EffectStatus::Indeterminate). The
    /// profile decides whether the effect actually succeeded, failed, needs
    /// compensation, etc.
    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError>;

    /// Portable requirements the destination must satisfy before this
    /// resource is allowed to bind. Typically translated into a call to
    /// destination capability policy (FortuneCookie in WasmOS).
    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement>;
}

/// Errors a [`ResourceProfile`] may surface during freeze, restore, or
/// reconciliation.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProfileError {
    /// No resource exists (any more) with the supplied `logical_id`.
    #[error("resource not found: {0}")]
    NotFound(String),
    /// The destination substrate cannot host this resource — a missing
    /// feature, wrong version, profile-name mismatch, or content drift.
    /// The caller may retry against a different destination that does
    /// meet the requirements.
    #[error("resource cannot be restored on this destination: {0}")]
    Incompatible(String),
    /// Destination capability policy refused to issue the authority this
    /// profile requires to rebind the resource.
    #[error("authority requirements not satisfied: {0}")]
    AuthorityDenied(String),
    /// Restoration was refused by the profile's own policy even though
    /// the destination is technically capable of hosting the resource —
    /// a workload-declared semantic decision (for example, a timer whose
    /// deadline has already passed under a `Reject` missed-fire policy).
    /// Unlike [`Self::Incompatible`], picking a different destination will not
    /// change the outcome; the rejection is intrinsic to the workload's
    /// intent for this resource.
    #[error("resource restoration rejected by profile policy: {0}")]
    Rejected(String),
    /// A generic profile-internal failure. Prefer more specific variants
    /// when available; this exists so profiles can surface unclassified
    /// implementation errors without inventing new variants.
    #[error("profile-internal error: {0}")]
    Internal(String),
}

/// Registry mapping profile name to boxed [`ResourceProfile`] implementations.
///
/// The substrate consults this registry when an envelope arrives — each
/// [`ResourceState::profile`] string is looked up here to find the code that
/// knows how to rebind it.
#[derive(Default)]
pub struct ProfileRegistry {
    profiles: HashMap<String, Box<dyn ResourceProfile + Send + Sync>>,
}

impl ProfileRegistry {
    /// Construct an empty registry. Equivalent to [`Default::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a profile. If a profile with the same [`ResourceProfile::name`]
    /// is already present, it is replaced and the previous value is returned.
    /// Replacement (rather than an error) lets substrates hot-swap
    /// implementations during tests and staged rollouts without ceremony;
    /// production wiring should assert uniqueness at boot if it cares.
    pub fn register(
        &mut self,
        profile: Box<dyn ResourceProfile + Send + Sync>,
    ) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        let key = profile.name().to_owned();
        self.profiles.insert(key, profile)
    }

    /// Look up a profile by [`ResourceProfile::name`]. Returns `None` when
    /// no profile is registered under that name — the caller decides
    /// whether an unknown profile is an error or a soft failure.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&(dyn ResourceProfile + Send + Sync)> {
        self.profiles.get(name).map(std::convert::AsRef::as_ref)
    }

    /// Iterate over `(name, profile)` pairs. Ordering is unspecified —
    /// `HashMap` insertion order is not stable across runs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &(dyn ResourceProfile + Send + Sync))> {
        self.profiles
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_ref()))
    }
}

impl std::fmt::Debug for ProfileRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileRegistry")
            .field("profiles", &self.profiles.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Adapter that makes an `Arc<P>` shareable through a
/// `Box<dyn ResourceProfile>` slot in a [`ProfileRegistry`], so the workload
/// and the substrate can both hold a handle to the same underlying profile.
///
/// Without this the workload would have to fish the profile back out of the
/// registry every time it wanted to call a domain method — and
/// [`ProfileRegistry::get`] only returns a `&dyn` reference, not the concrete
/// type. Cloning the `Arc` keeps the workload's direct handle and the
/// registry-owned trait object in sync: any mutation applied through either
/// side is visible to the other.
///
/// The type parameter is `?Sized` so a caller who already holds an
/// `Arc<dyn ResourceProfile + Send + Sync>` can wrap it directly, without
/// having to know the concrete profile type.
#[derive(Debug)]
pub struct SharedProfile<P: ResourceProfile + Send + Sync + ?Sized> {
    inner: Arc<P>,
}

impl<P: ResourceProfile + Send + Sync + ?Sized> SharedProfile<P> {
    /// Wrap `inner` so the same underlying profile can be registered in a
    /// [`ProfileRegistry`] while the caller retains its `Arc` handle.
    #[must_use]
    pub fn new(inner: Arc<P>) -> Self {
        Self { inner }
    }

    /// Borrow the wrapped `Arc`. Callers that need a fresh clone should
    /// call `.inner().clone()` — this borrow is deliberately a reference
    /// so a workload cannot accidentally increment the refcount just by
    /// touching the adapter.
    #[must_use]
    pub fn inner(&self) -> &Arc<P> {
        &self.inner
    }
}

impl<P: ResourceProfile + Send + Sync + ?Sized> ResourceProfile for SharedProfile<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        self.inner.freeze_resource(logical_id)
    }

    fn restore_resource(
        &self,
        state: &ResourceState,
        ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        self.inner.restore_resource(state, ctx)
    }

    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        self.inner.reconcile_effect(effect)
    }

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        self.inner.capability_requirements(logical_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Generation, WorkloadId};
    use crate::state::{Disposition, EffectStatus, ReplayPolicy};

    struct RejectAllProfile {
        name: String,
    }

    impl RejectAllProfile {
        fn new(name: impl Into<String>) -> Self {
            Self { name: name.into() }
        }
    }

    impl ResourceProfile for RejectAllProfile {
        fn name(&self) -> &str {
            &self.name
        }

        fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
            Ok(ResourceState {
                profile: self.name.clone(),
                logical_id: logical_id.to_owned(),
                disposition: Disposition::Reject,
                profile_state: vec![],
            })
        }

        fn restore_resource(
            &self,
            _state: &ResourceState,
            _ctx: &RestoreContext,
        ) -> Result<(), ProfileError> {
            Err(ProfileError::Incompatible(
                "reject-all rejects every restore".into(),
            ))
        }

        fn reconcile_effect(
            &self,
            _effect: &EffectState,
        ) -> Result<ReconciliationOutcome, ProfileError> {
            Ok(ReconciliationOutcome::Ignored)
        }

        fn capability_requirements(&self, _logical_id: &str) -> Vec<CapabilityRequirement> {
            Vec::new()
        }
    }

    fn sample_effect() -> EffectState {
        EffectState {
            operation_id: "op-1".into(),
            profile: "reject-all".into(),
            resource: "r-1".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: vec![],
        }
    }

    #[test]
    fn trait_is_object_safe_and_registry_dispatches() {
        let mut reg = ProfileRegistry::new();
        assert!(reg.register(Box::new(RejectAllProfile::new("reject-all"))).is_none());

        let looked_up = reg.get("reject-all").expect("profile should be registered");
        assert_eq!(looked_up.name(), "reject-all");

        let frozen = looked_up.freeze_resource("r-1").unwrap();
        assert_eq!(frozen.disposition, Disposition::Reject);
        assert_eq!(frozen.logical_id, "r-1");

        let ctx = RestoreContext::new(WorkloadId::new(), Generation::new(1));
        let err = looked_up.restore_resource(&frozen, &ctx).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));

        let outcome = looked_up.reconcile_effect(&sample_effect()).unwrap();
        assert!(matches!(outcome, ReconciliationOutcome::Ignored));

        assert!(looked_up.capability_requirements("r-1").is_empty());
    }

    #[test]
    fn registry_returns_none_for_unknown_and_some_after_registration() {
        let mut reg = ProfileRegistry::new();
        assert!(reg.get("kv").is_none());
        reg.register(Box::new(RejectAllProfile::new("kv")));
        assert!(reg.get("kv").is_some());
        assert!(reg.get("does-not-exist").is_none());
    }
}
