//! Measure the wgpu device init cost across three
//! sequential `litert_wgpu_init` cycles.
//!
//! §3 Phase E.j moved the wgpu Instance+Adapter+Device+Queue
//! quartet behind a process-shared `Arc<DeviceInner>`.
//! First `init` still pays the full `pollster::block_on`
//! adapter+device requests; every subsequent `init` is a
//! wait-free `OnceLock::get` + `Arc::clone`.  This test
//! prints per-init wall time as a `BENCH:` line so a
//! developer running `cargo test --release -p
//! litert-webgpu-delegate --features dispatch-runtime -- --nocapture`
//! can eyeball the split.
//!
//! Not a pass/fail assertion — timing tests are inherently
//! flaky and this is a diagnostic aid, not a regression
//! gate.

#![cfg(feature = "dispatch-runtime")]

use std::time::Instant;

use litert_webgpu_delegate::wgpu_bridge::{litert_wgpu_drop_device, litert_wgpu_init};

fn one_init_micros() -> Option<u128> {
    let t0 = Instant::now();
    let dev = unsafe { litert_wgpu_init() };
    let elapsed = t0.elapsed().as_micros();
    if dev.is_null() {
        return None;
    }
    unsafe { litert_wgpu_drop_device(dev) };
    Some(elapsed)
}

#[test]
fn phase_ej_session_cold_vs_warm_init() {
    // Take three back-to-back samples.  On a host with a
    // real wgpu backend the first should dominate the
    // second + third — the SHARED_DEVICE OnceLock is empty
    // on the first call and set thereafter.
    let s1 = match one_init_micros() {
        Some(s) => s,
        None => {
            eprintln!("BENCH: wgpu init returned null — no adapter; SKIP");
            return;
        }
    };
    let s2 = one_init_micros().expect("second init");
    let s3 = one_init_micros().expect("third init");

    eprintln!(
        "BENCH: litert-webgpu-delegate phase=E.j \
         init_micros_cold={s1} init_micros_warm2={s2} init_micros_warm3={s3}",
    );
    // Sanity: the shared-device path should be at least an
    // order of magnitude faster than the first init.  Guard
    // as a soft assertion — a wildly variance-heavy host
    // may not show it, but a well-behaved run should.  We
    // print a warning line rather than failing so this test
    // stays useful under load.
    if s1 > 100 && s2 * 10 < s1 {
        eprintln!(
            "BENCH: E.j warm/cold speedup >= 10x observed (cold={s1}us warm={s2}us)"
        );
    } else if s1 > 1000 && s2 * 3 >= s1 {
        eprintln!(
            "BENCH: NOTE E.j warm init not obviously faster — \
             cold={s1}us warm2={s2}us; environment may be preloaded, \
             or a stub build snuck in.",
        );
    }
}
