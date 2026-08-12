//! wasm32-wasip2 workload guest for ADR-0026 §F.6e end-to-end.
//!
//! Exercises `wasmcm:host/grants-introspect@0.1.0` from inside a
//! WasmCm sandbox — the interface the F.4b arm wires per-instance
//! when a workload declares an import for it. Runs three probes:
//!
//!   1. `has-grant("wasmos:host/kv/get")` — expected true
//!   2. `has-grant("wasmos:host/audit/append")` — expected false
//!   3. `list-grants()` — expected to enumerate every granted cap
//!
//! Returns `Ok("has-kv=true,has-audit=false,list=<names>")` on the
//! canonical success path so the native test can assert on both
//! the wire path AND the semantic correctness of the returned
//! `list<grant>` (proves the runtime-guest's aggregate canon-lift
//! surface).
//!
//! # Why everything lives under `#[cfg(target_family = "wasm")]`
//!
//! Same reason as `tests/e2e-audit-wasm/guest/src/lib.rs`: the WIT
//! world declares functions whose signatures only make sense in the
//! wasm-guest ABI. On native (`cargo check`) the whole implementation
//! is stubbed out so the cdylib compiles cleanly and does nothing.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

#[cfg(not(target_family = "wasm"))]
mod component {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        path: "wit",
        world: "grants-e2e-world",
        generate_all,
    });

    use exports::wasmcm_workload::grants_e2e::smoke::Guest as SmokeGuest;
    use wasmcm::host::grants_introspect as gi;

    struct Component;

    impl SmokeGuest for Component {
        fn run() -> Result<String, String> {
            // Probe 1: expected-granted cap. The native driver seeds
            // this exact cap-string via the router.
            let has_kv = gi::has_grant("wasmos:host/kv/get");

            // Probe 2: expected-ungranted cap. Same principal, but
            // the router doesn't hold this grant.
            let has_audit = gi::has_grant("wasmos:host/audit/append");

            // Probe 3: aggregate return. This is the "prove the
            // runtime-guest lifts `list<record>` returns end-to-end"
            // probe — the returned grants are the wire-order set the
            // router permitted.
            let names: Vec<String> = gi::list_grants()
                .into_iter()
                .map(|g| g.name)
                .collect();

            Ok(format!(
                "has-kv={has_kv},has-audit={has_audit},list={}",
                names.join("|")
            ))
        }
    }

    export!(Component);
}
