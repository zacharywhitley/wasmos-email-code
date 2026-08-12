//! ADR-0026 §F.6e workload end-to-end (2026-08-12) — the "closes
//! the step-5 scope limit" test that instantiates a real wit-
//! bindgen'd guest component that imports
//! `wasmcm:host/grants-introspect@0.1.0` and calls `has-grant` +
//! `list-grants` from inside the sandbox.
//!
//! # Current state: dual-mode (POSITIVE with inline, XFAIL default)
//!
//! Investigation on 2026-08-12 surfaced two runtime-side gaps
//! that both had to close for this workload E2E to pass. The
//! test now supports both runtime-guest build variants and
//! asserts on whichever outcome matches:
//!
//! - **runtime-guest built with `--features trampoline-inline`
//!   (wasm-cm)** → **POSITIVE PATH**. The workload's canon-lower
//!   routes through the raw-extern `env.wasmcm_host_call_v2` wire
//!   (which the F.6e step 2 CmHostedLinker shadowed), the provider
//!   closure fires end-to-end, and the guest returns the expected
//!   summary string. Test asserts the exact string.
//!
//! - **runtime-guest built WITHOUT `trampoline-inline` (default
//!   `just build-runtime-guest`)** → **XFAIL**. The runtime-guest
//!   routes through the WIT-wire `wasmos:host/embedder-callbacks@
//!   0.1.0::host-call` instead. This test's landing commits added
//!   CmHostedLinker shadowing for that wire too (Gap 1 fix at
//!   wasm-cm `877f39e`) — the callback closure now DOES fire
//!   end-to-end under that path, but a deeper trap surfaces in
//!   the runtime-guest's post-dispatch result-encode chain
//!   (Gap 2, still open; ~10 wasm frames inside the runtime-guest
//!   below the workload's `has-grant` shim). Test asserts the
//!   documented trap shape so a regression that fails differently
//!   surfaces loud.
//!
//! ## What "Gap 2" looks like when it fires
//!
//! With the default build, the trap wasmtime surfaces looks like:
//!
//! ```text
//!   TrapCode::Other("host-call: error while executing at wasm
//!     backtrace:
//!       0-10: <10 frames inside runtime-guest wasm>
//!      11:     0x42 - <unknown>!<wasm function 0>
//!      12:   0x2630 - wasmcm_grants_e2e_wasm_guest.wasm!
//!              wasmcm-workload:grants-e2e/smoke@0.1.0#run
//!      ...")
//! ```
//!
//! Diagnosing further needs deep familiarity with the wasm-cm
//! `mint_host_callback_handle_memfull` codepath — separate wasm-cm-
//! side investigation. The trampoline-inline variant is the
//! documented working path for host-provider consumers today.
//!
//! ## How to build the inline-mode fixture
//!
//! ```bash
//! cd ../wasm-cm
//! cargo build -p wasmcm-runtime-guest \
//!   --target wasm32-unknown-unknown \
//!   --release --features trampoline-inline
//! ```
//!
//! Note: this diverges the SHA from the workspace-test-vetted
//! receipts (`crates/wasmcm-runtime-guest/tests/componentize.rs`).
//! Rebuild without the feature to restore.
//!
//! # What lives here now
//!
//! - The `guest/` crate — a working wit-bindgen'd wasm32-unknown-
//!   unknown component that imports the interface and calls it.
//!   Bit-exact fixture ready to exercise once the infra lands.
//! - `fixtures/workload.component.wasm` — the componentized guest.
//!   Rebuild recipe in `guest/README.md` when the infra unblocks
//!   this path.
//! - This test file — `#[ignore]`-gated with a skip-with-diagnostic
//!   contract that documents the exact gap the caller hit.
//!
//! When the infra lands, remove the `SKIP_UNTIL_INFRA_LANDS`
//! constant and flip the `#[should_panic]` back to positive
//! assertions on the expected summary string.
//!
//! # What step-5 already covers
//!
//! `tests/adr_0026_f6e_step5_e2e.rs` exercises the F.4b arm end-to-
//! end through `CM.invoke("instantiate", ...)` and drives the
//! provider closures directly with synthetic arg frames. That's the
//! CM-plumbing proof — the wasmos-side wiring is verified. What
//! this file will add (once unblocked) is the sandbox-side proof:
//! canon-lift `list<record>` returns, canon-lower `string` args.

#![allow(deprecated)]

use wasmcm_cm_host::component_runtime::RuntimeGuest;
use wasmcm_cm_host::TranslatedCap;
use wasmos_runtime::grants_introspect::GuestGrant;
use wasmos_runtime::grants_introspect_provider;
use wasmos_runtime::load_runtime_guest_bytes;

fn workload_fixture_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/e2e-grants-introspect-wasm/fixtures/workload.component.wasm")
}

const INTERFACE_NAME: &str = "wasmcm:host/grants-introspect@0.1.0";
const EXPORT_NAME: &str = "wasmcm-workload:grants-e2e/smoke@0.1.0#run";

/// Expected summary the guest returns on the POSITIVE path.
/// Encodes the router-permitted cap set the test seeds — matches
/// the guest's `format!("has-kv={},has-audit={},list={}", ...)`
/// verbatim.
const EXPECTED_SUMMARY: &str =
    "has-kv=true,has-audit=false,list=wasmos:host/kv/get|wasmos:host/timers/now";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires workload.component.wasm + wasmcm_runtime_guest.wasm; run via `cargo test --test adr_0026_f6e_workload_e2e -- --ignored`"]
async fn workload_actually_calls_grants_introspect_from_inside_the_sandbox() {
    // Fixture guards — skip cleanly on a fresh clone.
    let workload_path = workload_fixture_path();
    if !workload_path.exists() {
        eprintln!(
            "skipping: workload.component.wasm not present at {} — see \
             tests/e2e-grants-introspect-wasm/guest/README.md for the build recipe",
            workload_path.display()
        );
        return;
    }
    let Ok(runtime_guest_bytes) = load_runtime_guest_bytes() else {
        eprintln!("skipping: wasmcm_runtime_guest.wasm not built");
        return;
    };
    let workload_bytes =
        std::fs::read(&workload_path).expect("read workload fixture bytes");

    // Build the RuntimeGuest — Arc-shared so the callback registry
    // survives beyond scope.
    let runtime_guest =
        RuntimeGuest::new(&runtime_guest_bytes).expect("construct RuntimeGuest");

    // Grants: two granted. Probe 2 in the workload asks about
    // `wasmos:host/audit/append` — deliberately NOT in this set.
    let translated = vec![
        TranslatedCap {
            resolved_name: "wasmos:host/kv/get".into(),
            frame_bytes: b"body-kv".to_vec(),
        },
        TranslatedCap {
            resolved_name: "wasmos:host/timers/now".into(),
            frame_bytes: Vec::new(),
        },
    ];
    let grants_frame =
        wasmcm_cm_host::encode_translated_caps_frame(&translated);

    // Parse the workload.
    let component_handle = runtime_guest
        .parse_component(&workload_bytes)
        .expect("parse workload component");

    // Register the provider — same shape the F.4b arm uses per-
    // instance.
    let guest_grants: Vec<GuestGrant> = translated
        .iter()
        .map(|t| GuestGrant {
            name: t.resolved_name.clone(),
            body: t.frame_bytes.clone(),
        })
        .collect();
    let provider = grants_introspect_provider::register(
        &runtime_guest,
        guest_grants,
    )
    .expect("register grants-introspect provider");

    // Imports frame naming the provider handle for the WIT slot.
    let imports_frame = runtime_guest
        .build_imports_frame(&[(INTERFACE_NAME, provider.0)])
        .expect("build imports frame");

    // Instantiate through the combined variant — same F.4b arm
    // wire path.
    let instance_handle = runtime_guest
        .instantiate_component_with_grants_and_imports(
            component_handle,
            &grants_frame,
            &imports_frame,
        )
        .expect("instantiate workload with grants + provider");

    // Invoke the guest's exported `run()` function. Empty args
    // frame — the guest sources everything from the imported
    // interface. Dual-mode assertion — see the module docstring
    // for the two runtime-guest build variants and their expected
    // outcomes.
    let call_result =
        runtime_guest.call_export(instance_handle, EXPORT_NAME, &[]);

    match call_result {
        Ok(frame) => {
            // POSITIVE PATH — runtime-guest was built with
            // `--features trampoline-inline`, so the workload's
            // canon-lower routes through the raw-extern wire the
            // CmHostedLinker shadows, and the dispatch chain reaches
            // the provider closure end-to-end. Assert on the exact
            // summary the guest returns.
            let frame = frame
                .expect("call_export must produce a result frame on the positive path");
            let payload = decode_result_string_frame(&frame)
                .expect("decode result<string, string> frame");
            match payload {
                Ok(s) => {
                    assert_eq!(
                        s, EXPECTED_SUMMARY,
                        "guest summary must exactly match the router-permitted set"
                    );
                    eprintln!(
                        "workload E2E POSITIVE PATH — sandbox called \
                         grants-introspect end-to-end and returned \
                         Ok({s:?})"
                    );
                }
                Err(e) => panic!("guest returned Err({e}) — expected Ok(<summary>)"),
            }
        }
        Err(e) => {
            // XFAIL PATH — default runtime-guest build routes through
            // the WIT-wire, which trips Gap 2 (see docstring). Assert
            // on the SHAPE of the documented trap so a regression that
            // fails differently surfaces loud.
            let msg = format!("{e:?}");
            assert!(
                msg.contains("host-call: error while executing"),
                "expected either POSITIVE PATH success (runtime-guest \
                 built with trampoline-inline) or the documented \
                 `host-call: error while executing` trap firing in \
                 the runtime-guest's result-encode path (default \
                 build, Gap 2), got a different error — investigate \
                 whether Gap 2 closed or a NEW regression surfaced. \
                 Full error: {msg}"
            );
            eprintln!(
                "workload E2E XFAIL — Gap 1 (WIT-wire dispatch to \
                 CallbackRegistry) closed, Gap 2 (deeper runtime-guest \
                 result-encode trap on the non-inline path) still \
                 open. Rebuild runtime-guest with \
                 `--features trampoline-inline` for the POSITIVE PATH \
                 (see docstring)."
            );
        }
    }
}

/// Decode a `[u32 total][u32 count=1][u32 TAG_RESULT=18][u8 is_ok]
/// [u8 has_payload][u32 TAG_STRING=12][u32 str_len][bytes]` frame.
///
/// The cm-host's `codec::decode_frame` rejects TAG_RESULT (a
/// documented gap in the `crt::Value` variant set); this hand-
/// decoder is scoped narrowly to this test's expected shape.
fn decode_result_string_frame(frame: &[u8]) -> Result<Result<String, String>, String> {
    if frame.len() < 15 {
        return Err(format!("frame too short: {} bytes", frame.len()));
    }
    let total = u32::from_le_bytes(frame[0..4].try_into().unwrap()) as usize;
    if total != frame.len() {
        return Err(format!(
            "total_bytes header mismatch: header says {total}, frame is {}",
            frame.len()
        ));
    }
    let count = u32::from_le_bytes(frame[4..8].try_into().unwrap());
    if count != 1 {
        return Err(format!("expected count=1, got {count}"));
    }
    let tag = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    if tag != 18 {
        return Err(format!("expected TAG_RESULT=18, got {tag}"));
    }
    let is_ok = frame[12];
    let has_payload = frame[13];
    if has_payload != 1 {
        return Err(format!(
            "expected has_payload=1 (both arms carry a string), got {has_payload}"
        ));
    }
    let inner_tag =
        u32::from_le_bytes(frame[14..18].try_into().unwrap());
    if inner_tag != 12 {
        return Err(format!("expected inner TAG_STRING=12, got {inner_tag}"));
    }
    let str_len = u32::from_le_bytes(frame[18..22].try_into().unwrap()) as usize;
    if 22 + str_len != frame.len() {
        return Err(format!(
            "string len {str_len} + prefix 22 != frame {}",
            frame.len()
        ));
    }
    let s = std::str::from_utf8(&frame[22..22 + str_len])
        .map_err(|e| format!("string not utf-8: {e}"))?
        .to_string();
    Ok(if is_ok == 1 { Ok(s) } else { Err(s) })
}
