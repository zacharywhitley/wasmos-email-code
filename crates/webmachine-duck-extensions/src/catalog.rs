// SPDX-License-Identifier: BSD-2-Clause
//
//! Catalog — `name → content-digest` map with tolerant deserialization.
//!
//! The on-disk shape is exactly the one already used in
//! `examples/tools/duckdb-extensions.catalog.json`:
//!
//! ```json
//! {
//!   "contract": { "package": "duckdb:extension", "major": 2 },
//!   "extensions": {
//!     "aba":     { "digest": "sha256:…", "contract_major": 2, "kind": "scalar" },
//!     "ascii85": { "digest": "sha256:…", "contract_major": 2, "kind": "scalar" }
//!   }
//! }
//! ```
//!
//! Fields not declared on `ExtensionCatalog` / `ExtensionEntry` are
//! **tolerated** via `#[serde(default)]` on the extras (kind, functions,
//! proof, version, etc.) — the catalog schema can grow forward-compatibly
//! without breaking loads. A `version` field on the top-level catalog is
//! parsed but not enforced here; catalog-side schema versioning belongs
//! to a later phase.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::error::LoaderError;

/// A content digest as it appears in the catalog and the WebMachine artifact
/// cache — a `sha256:<hex>` string. Kept as a newtype so the type system
/// distinguishes "the sha256 name of some blob" from "any old string" at
/// method boundaries. Roundtrips through serde as the raw string, so an
/// existing catalog JSON does not gain a wrapping object.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentDigest(pub String);

impl ContentDigest {
    /// Returns the raw `sha256:<hex>` string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns just the `<hex>` portion, i.e. what a filesystem-backed
    /// content store would use as its final path segment
    /// (`~/.webmachine/cache/sha256/<2>/<hex>`). Returns `None` if the
    /// digest is missing the `sha256:` prefix.
    pub fn hex(&self) -> Option<&str> {
        self.0.strip_prefix("sha256:")
    }

    /// Cheap syntactic sanity check — the digest is `sha256:` followed by
    /// 64 lowercase hex characters. Does NOT hash anything; verifying the
    /// bytes match the digest is the `ContentStore`'s job.
    pub fn is_well_formed(&self) -> bool {
        let Some(hex) = self.hex() else {
            return false;
        };
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// One entry in the catalog. Everything past `digest` is best-effort
/// metadata the loader passes through unopened; only `digest` is
/// load-bearing at Phase 1. `#[serde(default)]` on the optional fields
/// keeps deserialization tolerant of both old-shape (only `digest`) and
/// new-shape entries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionEntry {
    /// The `sha256:<hex>` digest of the extension's `.wasm` blob.
    pub digest: ContentDigest,

    /// Advisory hint for the contract major the extension was built
    /// against, if the catalog author bothered to fill it in. The loader
    /// uses this ONLY as a pre-fetch fast-fail — the authoritative check
    /// is `component_contract_major(engine, component, package)` at
    /// verify-contract time.
    #[serde(default)]
    pub contract_major: Option<u64>,

    /// e.g. `"scalar"`, `"aggregate"`, `"table"`. Passed through
    /// verbatim; the loader does not act on it in Phase 1.
    #[serde(default)]
    pub kind: Option<String>,

    /// Names of the DuckDB-side functions the extension registers. The
    /// loader trusts the component's `register-*` calls at runtime; this
    /// list is for diagnostics only.
    #[serde(default)]
    pub functions: Vec<String>,

    /// Freeform smoke-test note (`"LOAD aba; SELECT aba_validate(…);"`)
    /// from the catalog author. Not consumed by the loader.
    #[serde(default)]
    pub proof: Option<String>,
}

/// The declared contract package the catalog targets. Purely informational
/// at Phase 1 — the runtime guard uses the [`crate::DUCKDB_EXTENSION_MAJOR`]
/// constant plus the component's own `component_contract_major` — but
/// preserved for round-trip fidelity so re-serializing a catalog does not
/// drop the `contract` block. `#[serde(default)]` on each field means an
/// older catalog without `contract` still deserializes fine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractDecl {
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub major: Option<u64>,
    #[serde(default)]
    pub minor: Option<u64>,
}

impl Default for ContractDecl {
    fn default() -> Self {
        Self {
            package: None,
            major: None,
            minor: None,
        }
    }
}

/// The catalog itself. Serde-tolerant: unknown keys are ignored, missing
/// optional keys default. The `entries` field is the load-bearing surface.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtensionCatalog {
    /// Schema version — not enforced here. Present so Phase 6 (content-store
    /// integration) can bump the schema without breaking old readers.
    #[serde(default)]
    pub version: Option<u64>,

    /// The declared contract package + major/minor. Advisory.
    #[serde(default)]
    pub contract: ContractDecl,

    /// The `name → entry` map. This is the load-bearing surface — the
    /// registry resolves `LOAD <name>` through this map.
    #[serde(default, rename = "extensions")]
    pub entries: HashMap<String, ExtensionEntry>,
}

impl ExtensionCatalog {
    /// Parse a catalog from the JSON bytes of a file like
    /// `examples/tools/duckdb-extensions.catalog.json`. Returns
    /// [`LoaderError::Catalog`] on parse failure so the caller can propagate
    /// a single error type.
    pub fn from_json(bytes: &[u8]) -> Result<Self, LoaderError> {
        serde_json::from_slice(bytes).map_err(|e| LoaderError::Catalog(e.to_string()))
    }

    /// Number of extensions declared.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True iff the catalog has no extensions.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterate over the `(name, entry)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &ExtensionEntry)> {
        self.entries.iter()
    }

    /// Look up an entry by extension name. Returns
    /// [`LoaderError::UnknownExtension`] if the name is absent.
    pub fn lookup(&self, name: &str) -> Result<&ExtensionEntry, LoaderError> {
        self.entries.get(name).ok_or(LoaderError::UnknownExtension {
            name: name.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_CATALOG: &str = r#"
    {
      "$comment": "ignored",
      "contract": { "package": "duckdb:extension", "major": 2 },
      "extensions": {
        "aba":     { "digest": "sha256:aaaa", "contract_major": 2, "kind": "scalar", "functions": ["aba_validate"], "proof": "SELECT 1" },
        "ascii85": { "digest": "sha256:bbbb", "contract_major": 2, "kind": "scalar", "functions": ["ascii85_encode","ascii85_decode"] }
      }
    }"#;

    #[test]
    fn tolerates_extras_and_parses_two_entries() {
        let cat = ExtensionCatalog::from_json(REAL_CATALOG.as_bytes()).unwrap();
        assert_eq!(cat.len(), 2);
        assert_eq!(cat.contract.package.as_deref(), Some("duckdb:extension"));
        assert_eq!(cat.contract.major, Some(2));
        let aba = cat.lookup("aba").unwrap();
        assert_eq!(aba.digest.as_str(), "sha256:aaaa");
        assert_eq!(aba.functions, vec!["aba_validate"]);
    }

    #[test]
    fn missing_extensions_field_yields_empty_catalog() {
        let cat = ExtensionCatalog::from_json(b"{}").unwrap();
        assert!(cat.is_empty());
    }

    #[test]
    fn unknown_name_gives_typed_error() {
        let cat = ExtensionCatalog::from_json(REAL_CATALOG.as_bytes()).unwrap();
        let err = cat.lookup("nope").unwrap_err();
        assert!(matches!(err, LoaderError::UnknownExtension { .. }));
    }

    #[test]
    fn digest_hex_and_well_formed() {
        let d = ContentDigest("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string());
        assert_eq!(d.hex().unwrap().len(), 64);
        assert!(d.is_well_formed());
        let bad = ContentDigest("md5:xxx".to_string());
        assert!(bad.hex().is_none());
        assert!(!bad.is_well_formed());
    }
}
