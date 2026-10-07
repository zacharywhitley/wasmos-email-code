//! Provider registry (Phase 3.4 scaffold).
//!
//! A `Provider` is a named participant whose bytes are supplied at
//! composition time. The registry is a thin `HashMap<String, Provider>`
//! so Phase 3.5 CLI overrides (`--provider name=path`) can plug into
//! the same abstraction the WAC front-end uses when it resolves a
//! `use foo:bar as foo;` directive.
//!
//! Phase 3.2 landing just lays the type surface; wiring to the WAC
//! front-end lands with Phase 3.3.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default, Clone)]
pub struct ProviderRegistry {
    entries: BTreeMap<String, Provider>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, provider: Provider) {
        self.entries.insert(provider.name.clone(), provider);
    }

    pub fn get(&self, name: &str) -> Option<&Provider> {
        self.entries.get(name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Provider)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }
}
