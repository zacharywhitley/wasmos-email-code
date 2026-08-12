//! ADR-0026 §F.6e workload end-to-end (2026-08-12) — the "closes
//! the step-5 scope limit" test that instantiates a real wit-
//! bindgen'd guest component that imports
//! `wasmcm:host/grants-introspect@0.1.0` and calls `has-grant` +
//! `list-grants` from inside the sandbox.
//!
//! # Current state: XFAIL (deeper runtime gap remaining)
//!
//! Investigation on 2026-08-12 (during this test's initial wiring)
//! surfaced TWO gaps in the wasmos rust host stack, of which one is
//! now closed and the other remains:
//!
//! ## Gap 1 (FIXED, wasm-cm `<pending>`) — CmHostedLinker also
//! shadows the WIT-wire `wasmos:host/embedder-callbacks@0.1.0::
//! host-call` binding
//!
//! The runtime-guest's canon-lower memfull trampoline routes
//! host-provider dispatch through
//! `wasmos::host::embedder_callbacks::host_call(provider, func,
//! args)` — the WIT-wire binding, NOT the raw-extern
//! `wasmcm_host_call_v2` (which is only used when the runtime-guest
//! is built with `--features trampoline-inline`, and our
//! `just build-runtime-guest` recipe doesn't).
//!
//! The wasm-cm `hosts/rust` install_wit_embedder_callbacks handler
//! (`primitives.rs` around L1979) is an always-error stub
//! ("no HostCallbackDispatcher registered for provider_handle=N").
//! F.6e step 2's `CmHostedLinker` initially only shadowed the raw-
//! extern wire, so the WIT-wire path went straight to the stub.
//!
//! Fix: `CmHostedLinker::install_shadowing_dispatcher` now ALSO
//! shadows `wasmos:host/embedder-callbacks@0.1.0::host-call` and
//! routes it through the same `CallbackRegistry`. With that in
//! place, the workload's `has-grant("wasmos:host/kv/get")` call
//! reaches the wasmos-side provider closure end-to-end and the
//! closure returns the correct bool=true result frame.
//!
//! ## Gap 2 (OPEN) — deeper trap in the runtime-guest's result
//! encode/return path
//!
//! With Gap 1 fixed, the trap moves DEEPER — instead of "no
//! HostCallbackDispatcher registered" at the dispatch boundary, we
//! now observe a wasmtime `TrapCode::Other("host-call: error while
//! executing")` with a ~12-frame backtrace INSIDE the runtime-guest
//! wasm, firing AFTER the provider closure completed successfully.
//!
//! ```text
//!   TrapCode::Other("host-call: error while executing at wasm
//!     backtrace:
//!       0: 0x1362ef - <unknown>!<wasm function 4592>
//!       1: 0x13d05b - <unknown>!<wasm function 4672>
//!       2: 0x139be3 - <unknown>!<wasm function 4665>
//!       3: 0x1378eb - <unknown>!<wasm function 4597>
//!       4:   0x709f - <unknown>!<wasm function 181>
//!       5:  0x8e351 - <unknown>!<wasm function 1638>
//!       6:  0x8d618 - <unknown>!<wasm function 1627>
//!       7:  0x24fe8 - <unknown>!<wasm function 492>
//!       8:  0x20095 - <unknown>!<wasm function 455>
//!       9:  0x257f1 - <unknown>!<wasm function 500>
//!      10:  0x46de9 - <unknown>!<wasm function 754>
//!      11:     0x42 - <unknown>!<wasm function 0>
//!      12:   0x2630 - wasmcm_grants_e2e_wasm_guest.wasm!
//!              wasmcm-workload:grants-e2e/smoke@0.1.0#run
//!      ...")
//! ```
//!
//! Frames 0-10 are inside the runtime-guest's dispatch chain
//! (memfull trampoline, result frame encode, canon-lift back to
//! the workload's flat wasm signature). Frame 11 is the workload's
//! `has-grant` shim (`call_indirect table[0]`), frame 12 is
//! `smoke.run` (the caller).
//!
//! Diagnosing further requires deep familiarity with the wasm-cm
//! `mint_host_callback_handle_memfull` codepath and either
//! (a) rebuilding runtime-guest with `--features trampoline-inline`
//! + rerunning to see if the alternative wire is happier, or
//! (b) instrumenting the memfull-trampoline's post-dispatch result-
//! store path to identify which of `store_value_at_dyn`,
//! `call_realloc_dyn`, or the flat-i32 return trap-fires.
//! Deferred to a follow-up milestone.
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

/// Flip this to `false` when
/// `wasmos:host/transport@0.1.0::host-create-host-func-suspending`
/// gains a real callback-dispatch impl on the wasmos rust host
/// (`wasm-cm/hosts/rust/src/primitives.rs` around L1357). At that
/// point remove this constant and turn the diagnostic path into
/// positive assertions on the expected summary string.
const SKIP_UNTIL_INFRA_LANDS: bool = true;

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
    // interface.
    let call_result =
        runtime_guest.call_export(instance_handle, EXPORT_NAME, &[]);

    if SKIP_UNTIL_INFRA_LANDS {
        // XFAIL guard — see the module-level docstring for the
        // documented infra gap. We assert on the SHAPE of the
        // expected error so a future change that partially wires
        // the path but breaks in a different place surfaces as a
        // test failure (fail-loud on regression) rather than
        // silently passing.
        match call_result {
            Ok(_) => panic!(
                "workload E2E unexpectedly succeeded — the \
                 SKIP_UNTIL_INFRA_LANDS guard should be flipped off \
                 and this branch replaced with positive assertions \
                 on the returned summary string"
            ),
            Err(e) => {
                let msg = format!("{e:?}");
                assert!(
                    msg.contains("host-call: error while executing"),
                    "expected the documented `host-call: error while \
                     executing` trap firing in the runtime-guest's \
                     result-encode path (see the test docstring for \
                     Gap 2), got a different error — investigate \
                     whether the runtime-guest gap closed or a NEW \
                     regression surfaced. Full error: {msg}"
                );
                eprintln!(
                    "workload E2E XFAIL as expected — Gap 1 (WIT-wire \
                     dispatch to CallbackRegistry) closed, Gap 2 \
                     (deeper runtime-guest result-encode trap) still \
                     open. See the test docstring."
                );
            }
        }
        return;
    }

    // POSITIVE PATH — flip SKIP_UNTIL_INFRA_LANDS to false to enable.
    let frame = call_result
        .expect("call_export must succeed")
        .expect("call_export must produce a result frame");
    let payload = decode_result_string_frame(&frame)
        .expect("decode result<string, string> frame");
    match payload {
        Ok(s) => {
            assert_eq!(
                s,
                "has-kv=true,has-audit=false,list=wasmos:host/kv/get|wasmos:host/timers/now",
                "guest summary must exactly match the router-permitted set"
            );
        }
        Err(e) => panic!("guest returned Err({e}) — expected Ok(<summary>)"),
    }
}

/// Decode a `[u32 total][u32 count=1][u32 TAG_RESULT=18][u8 is_ok]
/// [u8 has_payload][u32 TAG_STRING=12][u32 str_len][bytes]` frame.
///
/// The cm-host's `codec::decode_frame` rejects TAG_RESULT (a
/// documented gap in the `crt::Value` variant set); this hand-
/// decoder is scoped narrowly to this test's expected shape.
#[allow(dead_code)]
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
