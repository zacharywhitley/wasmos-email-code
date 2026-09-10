//! Portable compose-consumer demo guest.
//!
//! Imports `sys:compose/plan@1.0.0`, constructs a minimal `plan-v1`,
//! calls `compute-digest`, and returns the returned digest's byte
//! length (32 for SHA-256).
//!
//! This is the smallest possible touch-test that the composer is
//! reachable through its exported sys:compose surface. `plan` is
//! deliberately pure — no wasi:filesystem preopens required — so the
//! guest works with a minimal capability grant.

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::sys::compose::types::{
        Capability, CapabilityLevel, DeterminismMode, LinkageMode, Policy, ResourceLimits,
    };
    use bindings::sys::compose::{emit, plan};

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            let p = plan::PlanV1 {
                version: "1".into(),
                root: "root".into(),
                components: vec![plan::ComponentSpec {
                    id: "root".into(),
                    digest: vec![0u8; 32],
                    source: None,
                }],
                bindings: vec![],
                secrets: vec![],
                policy: Policy {
                    determinism: DeterminismMode::Strict,
                    capabilities: vec![Capability {
                        name: "wasi-p2".into(),
                        level: CapabilityLevel::Required,
                    }],
                    tenant: None,
                    limits: ResourceLimits {
                        cpu_ms: None,
                        memory_bytes: None,
                        io_ops: None,
                    },
                },
                linkage: LinkageMode::Static,
                explicit_exports: vec![],
            };

            let digest = match plan::compute_digest(&p) {
                Ok(d) => d,
                Err(_) => return -1,
            };

            // Filesystem-backed round-trip: check_cache walks the
            // /emit-cache preopen. A fresh preopen must return None;
            // a hit implies leaked state across runs.
            if emit::check_cache(&digest).is_some() {
                return -2;
            }

            digest.len() as i32
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
