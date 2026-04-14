//! Profile registry — canonical lookup of built-in profile
//! descriptors by id (and optional version).
//!
//! The registry is intentionally tiny in v1: a `Vec` of the
//! six built-in descriptors and two lookup helpers.  Dynamic
//! profile registration (e.g. loading external profile files
//! at runtime) would be an additive change to this module.

use super::descriptors;
use super::types::MachineProfileDescriptor;

/// Build a fresh snapshot of every built-in profile descriptor.
///
/// Profiles are re-constructed on each call so callers that
/// mutate one (unlikely — descriptors are logically immutable)
/// can't accidentally affect the registry for other callers.
/// Cost is tiny: six `Vec::from(&'static [...])` allocations.
pub fn list_all() -> Vec<MachineProfileDescriptor> {
    descriptors::all_builtin()
}

/// Look up a profile descriptor by id.  Returns `None` if no
/// built-in profile matches.
pub fn lookup(profile_id: &str) -> Option<MachineProfileDescriptor> {
    descriptors::all_builtin()
        .into_iter()
        .find(|p| p.id == profile_id)
}

/// Look up a profile descriptor by id, requiring a specific
/// version.  Returns `None` if the id matches no profile OR if
/// the registered profile's `version` differs from `version`.
///
/// The validator uses this when a request supplies
/// `profile_version = Some(n)` — a version mismatch is treated
/// as a profile-not-found error upstream.
pub fn lookup_versioned(
    profile_id: &str,
    version: u32,
) -> Option<MachineProfileDescriptor> {
    lookup(profile_id).filter(|p| p.version == version)
}

#[cfg(test)]
mod tests {
    use super::super::types::DeviceClass;
    use super::*;

    #[test]
    fn lists_six_builtin_profiles() {
        let all = list_all();
        assert_eq!(all.len(), 6);
        let ids: Vec<_> = all.iter().map(|p| p.id).collect();
        assert!(ids.contains(&"linux-direct-v1"));
        assert!(ids.contains(&"legacy-pc-v1"));
        assert!(ids.contains(&"uefi-pc-v1"));
        assert!(ids.contains(&"netboot-v1"));
        assert!(ids.contains(&"test-payload-v1"));
        assert!(ids.contains(&"pcitest-v1"));
    }

    #[test]
    fn lookup_finds_known_profiles() {
        let p = lookup("linux-direct-v1").expect("registered");
        assert_eq!(p.id, "linux-direct-v1");
        assert_eq!(p.version, 1);
        assert!(p.required_classes.contains(&DeviceClass::Console));
    }

    #[test]
    fn lookup_returns_none_for_unknown() {
        assert!(lookup("nope-v99").is_none());
    }

    #[test]
    fn lookup_versioned_requires_version_match() {
        assert!(lookup_versioned("linux-direct-v1", 1).is_some());
        assert!(lookup_versioned("linux-direct-v1", 2).is_none());
    }

    #[test]
    fn every_profile_requires_cpu_and_memory() {
        for p in list_all() {
            assert!(
                p.required_classes.contains(&DeviceClass::CpuCore),
                "{} missing cpu-core",
                p.id
            );
            assert!(
                p.required_classes.contains(&DeviceClass::Memory),
                "{} missing memory",
                p.id
            );
        }
    }
}
