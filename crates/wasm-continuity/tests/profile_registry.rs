//! Integration exercises for [`ProfileRegistry`].
//!
//! Same-name registration replaces the existing entry rather than erroring;
//! the trade-off is spelled out in `ProfileRegistry::register`'s doc comment.

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, ProfileError, ProfileRegistry,
    ReconciliationOutcome, ResourceProfile, ResourceState, RestoreContext,
};

struct NamedProfile {
    name: String,
    tag: &'static str,
}

impl NamedProfile {
    fn new(name: impl Into<String>, tag: &'static str) -> Self {
        Self {
            name: name.into(),
            tag,
        }
    }
}

impl ResourceProfile for NamedProfile {
    fn name(&self) -> &str {
        &self.name
    }

    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        Ok(ResourceState {
            profile: self.name.clone(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Recreate,
            profile_state: self.tag.as_bytes().to_vec(),
        })
    }

    fn restore_resource(
        &self,
        _state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        Ok(())
    }

    fn reconcile_effect(
        &self,
        _effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        Ok(ReconciliationOutcome::Succeeded)
    }

    fn capability_requirements(&self, _logical_id: &str) -> Vec<CapabilityRequirement> {
        Vec::new()
    }
}

#[test]
fn distinct_names_remain_independently_accessible() {
    let mut reg = ProfileRegistry::new();
    reg.register(Box::new(NamedProfile::new("kv", "kv-v1")));
    reg.register(Box::new(NamedProfile::new("timer", "timer-v1")));

    let kv = reg.get("kv").expect("kv should be registered");
    let timer = reg.get("timer").expect("timer should be registered");

    assert_eq!(kv.name(), "kv");
    assert_eq!(timer.name(), "timer");

    let kv_frozen = kv.freeze_resource("demo").unwrap();
    let timer_frozen = timer.freeze_resource("t-1").unwrap();
    assert_eq!(kv_frozen.profile_state, b"kv-v1".to_vec());
    assert_eq!(timer_frozen.profile_state, b"timer-v1".to_vec());
}

#[test]
fn same_name_registration_replaces_prior_entry() {
    let mut reg = ProfileRegistry::new();
    assert!(reg
        .register(Box::new(NamedProfile::new("kv", "kv-v1")))
        .is_none());

    let displaced = reg
        .register(Box::new(NamedProfile::new("kv", "kv-v2")))
        .expect("prior kv should be returned");
    assert_eq!(displaced.name(), "kv");

    let current = reg.get("kv").expect("kv should still resolve");
    let frozen = current.freeze_resource("demo").unwrap();
    assert_eq!(frozen.profile_state, b"kv-v2".to_vec());
}
