//! Demo seed. Programmatically emits a typed `deployment-manifest`
//! record that points at the default control-plane + controller and
//! runs hello.wasm. No serialization in the contract — the seed
//! constructs and returns the record; the CLI receives it typed via
//! wit-bindgen.
//!
//! Path hints for the on-disk files ride on `satisfies` — a
//! `path=<relative-path>` prefix that the runner extracts. The WIT
//! record itself is content-addressed by digest; paths are an
//! MVP-era hint until the runner grows a real blob-store resolver.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::manifest::seed::Guest;
use bindings::tegmentum::manifest::types::{ComponentRef, DeploymentManifest};

struct Component;

impl Guest for Component {
    fn describe() -> Result<DeploymentManifest, String> {
        Ok(DeploymentManifest {
            name: Some("seed-demo".into()),
            control_plane: ComponentRef {
                digest: "blake3:0bf4a0139a160d69a223aa4c323e1eb33c65c566f3bef90ee6dd5e0c5641f9ca".into(),
                name: Some("adapter-wasmtime".into()),
                satisfies: Some(
                    "tegmentum:runtime/control; \
                     path=../../target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm"
                        .into(),
                ),
            },
            controller: ComponentRef {
                digest: "blake3:a2b923e2e42b230241f39049bf7c271e9ddde781d901dd1e3a4161de7ed89633".into(),
                name: Some("controller-allow-all".into()),
                satisfies: Some(
                    "tegmentum:admission/control (permissive); \
                     path=../../target/wasm32-unknown-unknown/release/controller_allow_all.wasm"
                        .into(),
                ),
            },
            target: ComponentRef {
                digest: "blake3:be0aadc924569d0df1c635bb6d52e49278072c540b3fcfb2f57941c61da37e47".into(),
                name: Some("hello".into()),
                satisfies: Some(
                    "root/run — pure computation, no imports; path=hello.wasm".into(),
                ),
            },
            schema_version: None,
            components: vec![],
            composition: vec![],
            workloads: vec![],
            caps_granted: vec![],
            preopens: vec![],
            required_features: vec![],
            metadata: vec![
                ("demo".into(), "seed-mode".into()),
                (
                    "shape".into(),
                    "typed WIT record — seed returns the manifest, no JSON in the contract".into(),
                ),
            ],
            manifest_digest: None,
        })
    }
}

bindings::export!(Component with_types_in bindings);
