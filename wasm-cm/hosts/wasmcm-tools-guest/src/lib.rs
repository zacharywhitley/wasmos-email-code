//! Guest Component Model implementation of `wasmos:tools/introspection`.
//!
//! Compiles to a `wasm32-unknown-unknown` `cdylib` that, once passed
//! through `wasm-tools component new`, becomes a real Component Model
//! component consumable by any embedder that speaks the
//! `wasmos:tools@0.1.0` package.
//!
//! # Build recipe
//!
//! ```sh
//! cargo build -p wasmcm-tools-guest --target wasm32-unknown-unknown --release
//! wasm-tools component new \
//!     target/wasm32-unknown-unknown/release/wasmcm_tools_guest.wasm \
//!     -o dist/wasmcm_tools.component.wasm
//! ```
//!
//! The `wasm-tools component new` pass reads the canonical-ABI
//! metadata `wit-bindgen` emitted into a custom section and wraps the
//! core module into a Component. No embedded WASI or component-model
//! adapter is required — the WIT declares no imports beyond what the
//! ABI itself needs.
//!
//! # Portability
//!
//! The heavy lifting (`wasmcm-parser`, `wasmcm-validator`, `wit-parser`
//! JSON / text / summary emission, plus the WIT-satisfaction subtype
//! walker) lives in [`wasmcm_tools_core`], compiled here for
//! `wasm32-unknown-unknown`. The guest is a thin adapter: it decodes
//! the wit-bindgen call, forwards to the library, and re-packages the
//! `Result<T, E>` as the WIT `result<…, string>`.

// wit-bindgen's generated tree drags a fair bit of code we can't lint
// (macro output). Silence noisy lints on that path only — the manual
// impl below carries the workspace lint bundle via [lints] in Cargo.toml.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// Same wasm-only cfg gate the sibling `wasi-p2-clocks-cm` uses. Building
// this crate for the host target (e.g. via `cargo check --workspace`)
// exercises everything the parity test needs without dragging
// `wit-bindgen`'s wasm-specific code paths in. Actual Component
// generation goes through `--target wasm32-unknown-unknown`.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "tools",
        path: "wit",
        generate_all,
    });

    use exports::wasmos::tools::introspection::Guest;

    pub(super) struct Component;

    impl Guest for Component {
        fn inspect_component(bytes: Vec<u8>) -> Result<String, String> {
            wasmcm_tools_core::inspect_component_json(&bytes, None).map_err(|e| format!("{e}"))
        }

        fn wit_source_to_json(source: String) -> Result<String, String> {
            wasmcm_tools_core::wit_source_to_json(&source, None).map_err(|e| format!("{e}"))
        }

        fn validate_component(bytes: Vec<u8>) -> Result<(), String> {
            wasmcm_tools_core::validate_bytes(&bytes)
        }

        fn validate_against(bytes: Vec<u8>, wit_source: String) -> Result<(), String> {
            wasmcm_tools_core::validate_against::validate_against_source(&bytes, &wit_source)
                .map_err(|e| format!("{e}"))
        }

        fn inspect_component_summary(bytes: Vec<u8>) -> Result<String, String> {
            wasmcm_tools_core::inspect_component_summary(
                &bytes,
                wasmcm_tools_core::DEFAULT_COMPONENT_LABEL,
            )
            .map_err(|e| format!("{e}"))
        }

        fn inspect_component_text(bytes: Vec<u8>) -> Result<String, String> {
            wasmcm_tools_core::inspect_component_text(&bytes, None).map_err(|e| format!("{e}"))
        }
    }

    export!(Component);
}
