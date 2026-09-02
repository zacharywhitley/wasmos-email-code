//! Wasm-custom-section parser for the `wasmos-provider-manifest`
//! carrier + one-shot boot pipeline into the pure `wasmos-resolver`
//! `resolve` algorithm.
//!
//! Extracted from the umbrella `wasmos-runtime::boot` module so the
//! same helper is available to consumers that don't (or can't) pull
//! in the full umbrella + its wasmtime pin — in particular the
//! ADR-0029 abstraction path (`wasmos-runtime-api`) is wasmtime-free,
//! and consumers on that path still need to walk a provider manifest
//! out of a `.wasm` custom section. The umbrella re-exports from this
//! crate under its historical `boot::` path for backward compatibility.
//!
//! ## What lives here
//!
//! - Re-exports of the resolver's public types
//!   ([`CapabilitySet`], [`ProviderManifest`], [`ResolveConfig`],
//!   [`Resolved`], [`SecurityLevel`], [`ResolveError`]) so callers
//!   need to know only one crate.
//! - [`parse_manifest_from_wasm`] extracts the
//!   `wasmos-provider-manifest` custom section from an adapter's
//!   compiled wasm bytes and parses the JSON. This is the reverse of
//!   the `#[link_section]` embed each adapter crate did in the Slice
//!   C carrier work.
//! - [`resolve_from_wasms`] is the one-shot boot pipeline: take a
//!   [`CapabilitySet`] + a list of adapter wasm byte-slices + a
//!   [`ResolveConfig`], extract each adapter's manifest, and hand
//!   the whole thing to [`resolve`].
//!
//! ## What DOESN'T live here
//!
//! - Bootstrap. Producing the [`CapabilitySet`] is Layer 1's job —
//!   the JS shim in `tegmentum/wasmbrowsers` / `tegmentum/wasmworkers`,
//!   or a native probe. This module accepts one and moves on.
//! - Post-resolution wiring. Once `resolve_from_wasms` returns a
//!   [`Resolved`] graph, the embedder is responsible for actually
//!   instantiating the selected adapters — that's product-specific
//!   and belongs downstream.
//! - Discovery from other carrier types (`package.json` field,
//!   Cargo metadata, sidecar file). Those are the JS-side / build-
//!   tool paths. Native adapters in this repo all compile as
//!   cargo-component cdylibs, so custom-section extraction is the
//!   only carrier a native embedder actually needs to read.

use serde_json;
use wasmparser::{Parser, Payload};

pub use wasmos_resolver::{
    resolve, Binding, CapabilityEntry, CapabilitySet, ProviderManifest, ResolveConfig,
    ResolveError, Resolved, SecurityLevel,
};

/// Custom-section name every adapter uses to carry its provider-
/// manifest bytes. Matches the `#[link_section = "…"]` attribute in
/// each `crates/adapter-*/src/lib.rs`.
pub const MANIFEST_SECTION: &str = "wasmos-provider-manifest";

/// Failure modes for [`parse_manifest_from_wasm`] and
/// [`resolve_from_wasms`].
#[derive(Debug)]
pub enum BootError {
    /// The bytes aren't a valid Wasm module — wasmparser rejected
    /// them before we found the manifest section.
    InvalidWasm(String),
    /// The wasm is valid but has no `wasmos-provider-manifest` custom
    /// section. Adapters compiled before Slice C's carrier work, or
    /// adapters shipping the manifest via a different carrier
    /// (package.json, sidecar), take this path.
    MissingManifest,
    /// The custom section exists but its bytes aren't valid UTF-8, or
    /// aren't valid JSON, or don't match the `ProviderManifest`
    /// schema.
    ManifestParse(String),
    /// The resolver itself refused a provider set. Wrap-not-flatten so
    /// callers can match against ADR-0001-specific failure modes
    /// (`NoCandidate`, `NoHardwareProvider`) without a second level of
    /// pattern matching. Displayed transparently.
    Resolve(ResolveError),
}

impl std::fmt::Display for BootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BootError::InvalidWasm(msg) => write!(f, "invalid wasm bytes: {msg}"),
            BootError::MissingManifest => write!(
                f,
                "wasm has no `{}` custom section (adapter didn't ship a provider manifest)",
                MANIFEST_SECTION
            ),
            BootError::ManifestParse(msg) => write!(f, "manifest parse error: {msg}"),
            BootError::Resolve(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BootError {}

impl From<ResolveError> for BootError {
    fn from(err: ResolveError) -> Self {
        BootError::Resolve(err)
    }
}

/// Extract the `wasmos-provider-manifest` custom section from an
/// adapter's compiled Wasm bytes and parse it as a
/// [`ProviderManifest`].
///
/// The section is authored by each adapter crate via
/// `#[unsafe(link_section = "wasmos-provider-manifest")] static _M:
/// [u8; N] = *include_bytes!("provider-manifest.json");` in the Slice
/// C carrier work — see any of `crates/adapter-*/src/lib.rs`.
///
/// This is a pure byte-in, struct-out helper: no wasmtime, no
/// filesystem, no instantiation. It's safe to call at build time from
/// a plain `cargo` binary as well as at boot time from a native
/// embedder.
pub fn parse_manifest_from_wasm(bytes: &[u8]) -> Result<ProviderManifest, BootError> {
    let mut manifest_bytes: Option<Vec<u8>> = None;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| BootError::InvalidWasm(e.to_string()))?;
        if let Payload::CustomSection(reader) = payload {
            if reader.name() == MANIFEST_SECTION {
                manifest_bytes = Some(reader.data().to_vec());
                // Don't break — a later section shadowing an earlier
                // one is a shape we'd rather catch. In practice adapters
                // only emit it once. If there are duplicates the later
                // one wins, matching the Wasm spec's read-through model
                // for custom sections.
            }
        }
    }

    let raw = manifest_bytes.ok_or(BootError::MissingManifest)?;
    let manifest: ProviderManifest =
        serde_json::from_slice(&raw).map_err(|e| BootError::ManifestParse(e.to_string()))?;
    Ok(manifest)
}

/// Boot-time convenience: take a [`CapabilitySet`], a set of adapter
/// Wasm byte-slices, and a [`ResolveConfig`]; extract each adapter's
/// manifest via [`parse_manifest_from_wasm`]; hand the whole thing to
/// the pure [`resolve`] algorithm; return the resolved binding graph.
///
/// Adapters that fail manifest extraction (invalid wasm, missing
/// section, unparseable JSON) short-circuit the whole call with a
/// [`BootError`] — you get every-or-nothing, matching ADR 0001
/// hard-rule #8 ("resolution fails at assembly or boot, never at
/// request time").
pub fn resolve_from_wasms(
    caps: &CapabilitySet,
    adapter_wasms: &[&[u8]],
    config: &ResolveConfig,
) -> Result<Resolved, BootError> {
    let manifests: Vec<ProviderManifest> = adapter_wasms
        .iter()
        .map(|bytes| parse_manifest_from_wasm(bytes))
        .collect::<Result<_, _>>()?;
    let resolved = resolve(caps, &manifests, config)?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal core-wasm module with a `wasmos-provider-manifest`
    /// custom section carrying `payload`. Hand-assembled bytes so the
    /// test has no build-time dep on `wasm-encoder`.
    ///
    /// Layout:
    ///   \0asm  magic (4B)
    ///   0x01 0x00 0x00 0x00   version=1 (little-endian)
    ///   section id 0 (custom), size (uLEB128), name-length (uLEB128),
    ///   name bytes, payload bytes.
    fn wasm_with_manifest_section(payload: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"\0asm");
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);

        // Custom section body = uLEB128(name_len) + name + payload.
        let name = MANIFEST_SECTION.as_bytes();
        let mut body: Vec<u8> = Vec::new();
        write_uleb128(&mut body, name.len() as u64);
        body.extend_from_slice(name);
        body.extend_from_slice(payload);

        out.push(0x00); // section id 0 = custom
        write_uleb128(&mut out, body.len() as u64);
        out.extend_from_slice(&body);
        out
    }

    fn write_uleb128(out: &mut Vec<u8>, mut n: u64) {
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if n == 0 {
                return;
            }
        }
    }

    #[test]
    fn parse_extracts_and_deserializes_manifest() {
        let json = br#"{
            "name": "adapter-test",
            "requires": ["wasm:mvp"],
            "enhanced-by": ["wasm:simd"],
            "provides": ["wasmos:runtime/core"],
            "priority": 100,
            "security-level": "hardware"
        }"#;
        let wasm = wasm_with_manifest_section(json);
        let m = parse_manifest_from_wasm(&wasm).expect("should parse");
        assert_eq!(m.name, "adapter-test");
        assert_eq!(m.requires, vec!["wasm:mvp"]);
        assert_eq!(m.enhanced_by, vec!["wasm:simd"]);
        assert_eq!(m.provides, vec!["wasmos:runtime/core"]);
        assert_eq!(m.priority, 100);
        assert_eq!(m.security_level, Some(SecurityLevel::Hardware));
    }

    #[test]
    fn parse_missing_section_returns_missing_manifest() {
        let wasm = wasm_with_manifest_section(b"placeholder");
        // Strip the custom section by re-emitting only the header.
        let mut header_only = Vec::from(&wasm[..8]);
        // Add one unrelated custom section so the file is still valid
        // wasm — MissingManifest is about our named section being
        // absent, not about wasm having no customs at all.
        let name = b"unrelated";
        let mut body: Vec<u8> = Vec::new();
        write_uleb128(&mut body, name.len() as u64);
        body.extend_from_slice(name);
        header_only.push(0x00);
        write_uleb128(&mut header_only, body.len() as u64);
        header_only.extend_from_slice(&body);

        match parse_manifest_from_wasm(&header_only) {
            Err(BootError::MissingManifest) => {}
            other => panic!("expected MissingManifest, got {:?}", other),
        }
    }

    #[test]
    fn parse_invalid_json_returns_manifest_parse() {
        let wasm = wasm_with_manifest_section(b"this is not json");
        match parse_manifest_from_wasm(&wasm) {
            Err(BootError::ManifestParse(_)) => {}
            other => panic!("expected ManifestParse, got {:?}", other),
        }
    }

    #[test]
    fn parse_invalid_wasm_returns_invalid_wasm() {
        // Not a wasm file at all — wasmparser will reject the header.
        let junk = b"not a wasm file";
        match parse_manifest_from_wasm(junk) {
            Err(BootError::InvalidWasm(_)) => {}
            other => panic!("expected InvalidWasm, got {:?}", other),
        }
    }

    #[test]
    fn resolve_from_wasms_end_to_end() {
        let json_a = br#"{
            "name": "adapter-a",
            "requires": ["wasm:mvp"],
            "provides": ["wasmos:runtime/core"],
            "priority": 100
        }"#;
        let json_b = br#"{
            "name": "adapter-b",
            "requires": ["wasm:mvp", "wasm:gc"],
            "provides": ["wasmos:runtime/core"],
            "priority": 200
        }"#;
        let wasm_a = wasm_with_manifest_section(json_a);
        let wasm_b = wasm_with_manifest_section(json_b);

        // Only wasm:mvp available; adapter-b requires wasm:gc, so
        // adapter-a wins even though B has higher priority.
        let caps = CapabilitySet {
            source: "test".to_string(),
            entries: vec![CapabilityEntry {
                name: "wasm:mvp".to_string(),
                native: true,
                available: true,
                provider: None,
            }],
        };
        let config = ResolveConfig::default();
        let resolved = resolve_from_wasms(&caps, &[wasm_a.as_slice(), wasm_b.as_slice()], &config)
            .expect("should resolve");
        assert_eq!(resolved.bindings.len(), 1);
        assert_eq!(resolved.bindings[0].provider, "adapter-a");
    }
}
