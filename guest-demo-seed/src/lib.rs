//! Demo seed. Programmatically emits a deployment-manifest whose
//! target is a small hello wasm.
//!
//! The JSON is hand-assembled to keep dependencies minimal — a real
//! seed would use serde. Both approaches produce bytes that the CLI
//! deserializes with the same JSON parser it uses for a manifest on
//! disk.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::manifest::seed::Guest;

struct Component;

impl Guest for Component {
    fn describe() -> Result<Vec<u8>, String> {
        // Paths in the returned manifest are RELATIVE. The runner
        // resolves them against the seed file's parent directory —
        // same convention it uses for `manifest.json` files. A seed
        // shipped in `manifests/` looks for its dependencies in
        // sibling paths.
        let json = r#"{
    "name": "seed-demo",
    "control-plane": {
        "name": "adapter-wasmtime",
        "satisfies": "tegmentum:runtime/control",
        "digest": "blake3:c7ac83773b71634df124d9bfa8b337bf5441deec927eabb5eea69003a8f8ed50",
        "path": "../../target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm"
    },
    "controller": {
        "name": "controller-allow-all",
        "satisfies": "tegmentum:admission/control (permissive)",
        "digest": "blake3:33daf37d73feb0b1c75858ec4d0d3dd2c94bf13a610b169a8692e6913482f74c",
        "path": "../../target/wasm32-unknown-unknown/release/controller_allow_all.wasm"
    },
    "target": {
        "name": "hello",
        "satisfies": "root/run — pure computation, no imports",
        "digest": "blake3:be0aadc924569d0df1c635bb6d52e49278072c540b3fcfb2f57941c61da37e47",
        "path": "hello.wasm"
    },
    "metadata": [
        ["demo", "seed-mode"],
        ["shape", "programmatic manifest producer; CLI calls describe() and runs the result"]
    ]
}"#;
        Ok(json.as_bytes().to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
