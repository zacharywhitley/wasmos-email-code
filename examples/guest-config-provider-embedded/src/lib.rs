//! Reference embedded WasmOS configuration provider.
//!
//! Exports `wasmos:configuration/provider@1.0.0` and returns a
//! hardcoded system-configuration payload. The body is a minimal
//! JSON document; the runtime treats the bytes as opaque and the
//! slice 2 host resolver just verifies the round-trip.
//!
//! Real provider components would consult HTTP / filesystem /
//! signing services via imported capabilities; this one is
//! intentionally the smallest thing that proves the resolver's
//! happy path.

// wit-bindgen expansion in bindings.rs (wasm target only). See workspace
// Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. Native workspace
// build produces an empty cdylib. Mirrors the pattern in every
// other cargo-component guest example under examples/.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        include!("bindings.rs");
    }

    use bindings::exports::wasmos::configuration::provider::{
        BootContext, ConfigurationError, Guest, SystemConfiguration,
    };
    // ProvenanceRecord lives under the shared `types` interface (used
    // by `provider` via `use types.{...}`); wit-bindgen surfaces the
    // shared decls at the `types` path rather than re-exporting them
    // through `provider`.
    use bindings::wasmos::configuration::types::ProvenanceRecord;

    /// The hardcoded configuration payload. Small JSON document that
    /// declares just a metadata block — the exact shape doesn't matter
    /// for slice 2 (the resolver only checks the byte-level round
    /// trip); it grows into a real system-configuration schema in
    /// slice 3+ once the consumer names its fields.
    const BODY: &str = r#"{
        "metadata": {
            "profile": "embedded-default",
            "description": "Embedded fallback provider"
        }
    }"#;

    /// Content-type declared so the future consumer can multiplex
    /// providers that ship different encodings.
    const CONTENT_TYPE: &str = "application/json";

    /// Stable digest for the payload. Slice 2 keeps this hardcoded
    /// so the test can byte-check; slice 3 grows a real content-
    /// addressable hash once the body actually varies.
    const DIGEST: &str = "sha256:embedded-provider-slice2-stub";

    const CONFIG_ID: &str = "embedded-default";
    const VERSION: &str = "1.0.0";

    struct Component;

    impl Guest for Component {
        fn get_configuration(
            _context: BootContext,
        ) -> Result<SystemConfiguration, ConfigurationError> {
            Ok(SystemConfiguration {
                configuration_id: CONFIG_ID.into(),
                version: VERSION.into(),
                digest: DIGEST.into(),
                body_content_type: CONTENT_TYPE.into(),
                body: BODY.as_bytes().to_vec(),
                provenance: vec![ProvenanceRecord {
                    source_id: "embedded".into(),
                    source_type: "embedded-component".into(),
                    source_reference: "guest-config-provider-embedded".into(),
                    source_digest: DIGEST.into(),
                    priority: 0,
                    signer: None,
                }],
            })
        }
    }

    bindings::export!(Component with_types_in bindings);
}
