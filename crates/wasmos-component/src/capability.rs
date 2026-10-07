//! Capabilities and capability sets.
//!
//! Canonical capability tags map WIT interface namespaces to the
//! authority they imply. The mapping is deliberately conservative: a
//! WIT interface not in the registry is treated as `Capability::Other`
//! so an optimization never silently drops it from the authority
//! calculation.

use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    Filesystem,
    Network,
    Time,
    Random,
    Env,
    Stdio,
    Identity,
    Authorization,
    /// Unknown WIT namespace. Always treated as a non-trivial authority.
    Other,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Filesystem => "filesystem",
            Capability::Network => "network",
            Capability::Time => "time",
            Capability::Random => "random",
            Capability::Env => "env",
            Capability::Stdio => "stdio",
            Capability::Identity => "identity",
            Capability::Authorization => "authorization",
            Capability::Other => "other",
        }
    }
}

/// Map a WIT interface name (e.g. `wasi:filesystem/types@0.2.0`) to its
/// capability tag.
pub fn capability_for_interface(name: &str) -> Capability {
    let ns = name.split([':', '/', '@']).next().unwrap_or(name);
    match ns {
        "wasi" => match name
            .split(':')
            .nth(1)
            .and_then(|rest| rest.split('/').next())
        {
            Some("filesystem") => Capability::Filesystem,
            Some("sockets") | Some("http") | Some("io") => Capability::Network,
            Some("clocks") => Capability::Time,
            Some("random") => Capability::Random,
            Some("cli") => Capability::Stdio,
            Some("logging") => Capability::Stdio,
            _ => Capability::Other,
        },
        "wasmos" => match name
            .split(':')
            .nth(1)
            .and_then(|rest| rest.split('/').next())
        {
            Some("identity") => Capability::Identity,
            Some("authorization") => Capability::Authorization,
            _ => Capability::Other,
        },
        _ => Capability::Other,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilitySet(pub(crate) BTreeSet<Capability>);

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_iter<I: IntoIterator<Item = Capability>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }

    pub fn insert(&mut self, cap: Capability) -> bool {
        self.0.insert(cap)
    }

    pub fn contains(&self, cap: Capability) -> bool {
        self.0.contains(&cap)
    }

    pub fn is_subset(&self, other: &CapabilitySet) -> bool {
        self.0.is_subset(&other.0)
    }

    pub fn union(&self, other: &CapabilitySet) -> CapabilitySet {
        CapabilitySet(self.0.union(&other.0).copied().collect())
    }

    pub fn difference(&self, other: &CapabilitySet) -> CapabilitySet {
        CapabilitySet(self.0.difference(&other.0).copied().collect())
    }

    pub fn iter(&self) -> impl Iterator<Item = Capability> + '_ {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_namespace_maps_to_filesystem_cap() {
        assert_eq!(
            capability_for_interface("wasi:filesystem/types@0.2.0"),
            Capability::Filesystem
        );
    }

    #[test]
    fn unknown_namespace_maps_to_other() {
        assert_eq!(
            capability_for_interface("vendor:foo/bar"),
            Capability::Other
        );
    }

    #[test]
    fn subset_check_works() {
        let a = CapabilitySet::from_iter([Capability::Filesystem]);
        let b = CapabilitySet::from_iter([Capability::Filesystem, Capability::Network]);
        assert!(a.is_subset(&b));
        assert!(!b.is_subset(&a));
    }
}
