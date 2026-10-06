//! §23 Cosmonic ↔ Inspector bridge.
//!
//! Translates the Cosmonic adapter's platform-neutral
//! `PlatformConstraints` into the Inspector's
//! `AuthorityContribution`. The authority model composes any
//! number of contributions; this bridge lets the Cosmonic
//! platform join that composition without either upstream
//! naming the other.

use wasmos_authority_model::{
    AuthorityContribution, FilesystemGrant, Layer, NetworkGrant, Persistence,
};
use wasmos_cosmonic_adapter::{
    FilesystemBackingKind, FilesystemRoot, PlatformConstraints,
};

/// Translate a Cosmonic/platform constraints snapshot into one
/// Inspector contribution. The contribution carries the Platform
/// layer attribution.
pub fn constraints_to_contribution(c: &PlatformConstraints) -> AuthorityContribution {
    AuthorityContribution {
        filesystem: c
            .filesystem_roots
            .iter()
            .map(fs_root_to_grant)
            .collect(),
        network: c.allowed_hosts.as_ref().map(|hosts| {
            hosts
                .iter()
                .map(|h| NetworkGrant {
                    display: h.clone(),
                    host_match: h.clone(),
                    ports: vec![443],
                    granted_by: vec![Layer::Platform],
                })
                .collect()
        }),
        // The adapter doesn't speak to capabilities / secrets /
        // compute today — those are wasmos-side concepts. Any
        // integration there lands in a later bridge slice.
        capabilities: Vec::new(),
        secrets: Vec::new(),
        compute: Vec::new(),
    }
}

fn fs_root_to_grant(r: &FilesystemRoot) -> FilesystemGrant {
    FilesystemGrant {
        guest_path: r.guest_path.clone(),
        read: r.read,
        write: r.write,
        persistence: persistence_for(r.backing_kind),
        backing_label: backing_label(r.backing_kind),
        granted_by: vec![Layer::Platform],
    }
}

fn persistence_for(kind: FilesystemBackingKind) -> Persistence {
    match kind {
        FilesystemBackingKind::EphemeralTmp => Persistence::Ephemeral,
        FilesystemBackingKind::Volume => Persistence::MachinePersistent,
        FilesystemBackingKind::ZeroFs => Persistence::GloballyPersistent,
        FilesystemBackingKind::HostFilesystem => Persistence::MachinePersistent,
        FilesystemBackingKind::Unknown => Persistence::Ephemeral,
    }
}

fn backing_label(kind: FilesystemBackingKind) -> String {
    match kind {
        FilesystemBackingKind::EphemeralTmp => "ephemeral-tmp".into(),
        FilesystemBackingKind::Volume => "platform-volume".into(),
        FilesystemBackingKind::ZeroFs => "zerofs".into(),
        FilesystemBackingKind::HostFilesystem => "host-fs".into(),
        FilesystemBackingKind::Unknown => "unknown".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_cosmonic_adapter::{PlatformConstraints, PlatformIdentity};

    #[test]
    fn empty_constraints_translate_to_empty_contribution() {
        let c = PlatformConstraints::default();
        let contrib = constraints_to_contribution(&c);
        assert!(contrib.filesystem.is_empty());
        assert!(contrib.network.is_none());
        assert!(contrib.capabilities.is_empty());
    }

    #[test]
    fn allowed_hosts_become_platform_attributed_network_grants() {
        let c = PlatformConstraints {
            platform: PlatformIdentity::default(),
            allowed_hosts: Some(vec!["github.com".into(), "crates.io".into()]),
            ..Default::default()
        };
        let contrib = constraints_to_contribution(&c);
        let net = contrib.network.expect("Some when adapter said Some");
        assert_eq!(net.len(), 2);
        assert!(net.iter().all(|g| g.granted_by.contains(&Layer::Platform)));
        assert!(net.iter().all(|g| g.ports == vec![443]));
    }

    #[test]
    fn none_hosts_passes_none_through() {
        // If the adapter says "unknown", the contribution says
        // "no opinion on network" — the composer intersects
        // accordingly.
        let c = PlatformConstraints {
            allowed_hosts: None,
            ..Default::default()
        };
        let contrib = constraints_to_contribution(&c);
        assert!(contrib.network.is_none());
    }

    #[test]
    fn filesystem_backing_kind_maps_to_persistence() {
        let make = |kind: FilesystemBackingKind| PlatformConstraints {
            filesystem_roots: vec![FilesystemRoot {
                guest_path: "/x".into(),
                read: true,
                write: true,
                backing_kind: kind,
            }],
            ..Default::default()
        };
        let test_cases = [
            (FilesystemBackingKind::EphemeralTmp, Persistence::Ephemeral),
            (FilesystemBackingKind::Volume, Persistence::MachinePersistent),
            (FilesystemBackingKind::ZeroFs, Persistence::GloballyPersistent),
            (
                FilesystemBackingKind::HostFilesystem,
                Persistence::MachinePersistent,
            ),
            (FilesystemBackingKind::Unknown, Persistence::Ephemeral),
        ];
        for (kind, expected) in test_cases {
            let c = make(kind);
            let contrib = constraints_to_contribution(&c);
            assert_eq!(contrib.filesystem[0].persistence, expected, "{kind:?}");
        }
    }
}
