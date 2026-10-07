//! Authority propagation.

use component_ir::{component::EntityType, ComponentId, Program};

use crate::capability::{capability_for_interface, Capability, CapabilitySet};

/// An authority domain is the enclosure a Component inhabits. In Phase
/// 7 scope: a single implicit domain per Component. Multi-domain
/// composition (Phase 8+) lifts this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityDomain {
    pub component: ComponentId,
    pub capabilities: CapabilitySet,
}

/// What a candidate transformation does to a subject's authority.
/// Pass contracts carry this; the pass manager rejects any plan whose
/// composed effect introduces a capability not in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorityEffect {
    Preserve,
    Remove(CapabilitySet),
    Introduce(CapabilitySet),
    Merge(Vec<AuthorityDomain>),
}

pub fn authority_of(program: &Program, component: ComponentId) -> AuthorityDomain {
    let mut set = CapabilitySet::new();
    let c = &program.components[component];
    for port in &c.imports {
        match &port.entity {
            EntityType::Interface(_) | EntityType::Instance(_) => {
                // Instance imports carry the capability named by the
                // originating WIT interface — we read it off the port
                // name, which the binary front-end populates with the
                // interface's fully-qualified identifier.
                set.insert(capability_for_interface(&port.name));
            }
            EntityType::Function(_) => {
                set.insert(capability_for_interface(&port.name));
            }
            _ => {}
        }
    }
    AuthorityDomain {
        component,
        capabilities: set,
    }
}

/// Composed authority: the union over a set of domains. Used by Merge-
/// style transformations.
pub fn compose_authority(domains: &[AuthorityDomain]) -> CapabilitySet {
    let mut out = CapabilitySet::new();
    for d in domains {
        for c in d.capabilities.iter() {
            out.insert(c);
        }
    }
    out
}

/// Check that applying `effect` to the input domain does not introduce
/// any capability not already present. This is the hard constraint the
/// solver-planning §47 security invariant encodes.
pub fn check_effect_is_authority_safe(
    before: &CapabilitySet,
    effect: &AuthorityEffect,
) -> Result<(), Capability> {
    match effect {
        AuthorityEffect::Preserve => Ok(()),
        AuthorityEffect::Remove(_) => Ok(()),
        AuthorityEffect::Introduce(new_caps) => {
            for c in new_caps.iter() {
                if !before.contains(c) {
                    return Err(c);
                }
            }
            Ok(())
        }
        AuthorityEffect::Merge(domains) => {
            let composed = compose_authority(domains);
            for c in composed.iter() {
                if !before.contains(c) {
                    return Err(c);
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_is_always_safe() {
        let before = CapabilitySet::from_iter([Capability::Filesystem]);
        check_effect_is_authority_safe(&before, &AuthorityEffect::Preserve).unwrap();
    }

    #[test]
    fn introducing_new_cap_is_rejected() {
        let before = CapabilitySet::from_iter([Capability::Filesystem]);
        let effect = AuthorityEffect::Introduce(CapabilitySet::from_iter([Capability::Network]));
        let err = check_effect_is_authority_safe(&before, &effect).unwrap_err();
        assert_eq!(err, Capability::Network);
    }

    #[test]
    fn merge_within_bounds_is_safe() {
        let before =
            CapabilitySet::from_iter([Capability::Filesystem, Capability::Network]);
        let domains = vec![AuthorityDomain {
            component: <ComponentId as component_ir::ArenaId>::from_index(0),
            capabilities: CapabilitySet::from_iter([Capability::Filesystem]),
        }];
        check_effect_is_authority_safe(&before, &AuthorityEffect::Merge(domains)).unwrap();
    }
}
