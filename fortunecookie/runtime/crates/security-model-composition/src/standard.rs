//! Security-sensitive standard implications.
//!
//! Ships the FC-0032 §13 canonical examples as constructor
//! functions. A caller supplies the specific CapabilityIds in
//! its model that correspond to each abstract role
//! (`credential`, `network`, `derived_service`); the library
//! doesn't hardcode ids.
//!
//! Every standard implication surfaces a distinct label so
//! audit consumers can group derived grants by rule origin.

use security_model_authority::{resource::ResourceSelector, action::Action};
use security_model_core::CapabilityId;

use crate::CapabilityImplication;

/// FC-0032 §13 example: credentials + network → derived
/// service.
///
/// Given a caller that holds both the credential-read capability
/// AND a network capability, the composition can effectively
/// use the credential to call the service — even if the caller
/// was never granted the service capability directly. This
/// implication makes that latent authority *explicit* so the
/// envelope verifier sees it.
pub fn credentials_plus_network(
    credential_cap: CapabilityId,
    network_cap: CapabilityId,
    derived_service_cap: CapabilityId,
) -> CapabilityImplication {
    CapabilityImplication {
        label: "credentials-plus-network".into(),
        inputs: vec![credential_cap, network_cap],
        output: derived_service_cap,
        output_actions: vec![Action::from("invoke").to_string()],
        output_resources: ResourceSelector::any(),
    }
}

/// FC-0032 §13 example: filesystem-secret + network → derived
/// service. Structurally identical to the credential variant but
/// distinct label so audit distinguishes the two paths.
pub fn filesystem_secret_plus_network(
    fs_secret_cap: CapabilityId,
    network_cap: CapabilityId,
    derived_service_cap: CapabilityId,
) -> CapabilityImplication {
    CapabilityImplication {
        label: "filesystem-secret-plus-network".into(),
        inputs: vec![fs_secret_cap, network_cap],
        output: derived_service_cap,
        output_actions: vec![Action::from("invoke").to_string()],
        output_resources: ResourceSelector::any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::ENTITY_ID_LEN;

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    #[test]
    fn credentials_plus_network_names_two_inputs() {
        let r = credentials_plus_network(cap(0x11), cap(0x22), cap(0x33));
        assert_eq!(r.inputs.len(), 2);
        assert_eq!(r.label, "credentials-plus-network");
    }

    #[test]
    fn filesystem_secret_plus_network_uses_distinct_label() {
        let a = credentials_plus_network(cap(0x11), cap(0x22), cap(0x33));
        let b = filesystem_secret_plus_network(cap(0x11), cap(0x22), cap(0x33));
        assert_ne!(a.label, b.label);
    }
}
