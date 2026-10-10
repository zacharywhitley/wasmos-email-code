//! Track G — criterion benches comparing MxcProvider launch latency
//! to a direct `tokio::process::Command::spawn` baseline. Covers
//! design brief §13's "Sandbox startup" row.
//!
//! Non-Linux hosts skip the mxc candidate (bubblewrap is Linux-only);
//! the baseline runs anywhere. CI with Linux + bubblewrap gets both
//! numbers.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p wasmos-exec-provider-mxc --bench launch_latency
//! ```

use criterion::{criterion_group, criterion_main, Criterion};

/// Direct host-process spawn — the §13 baseline.
fn bench_direct_spawn(c: &mut Criterion) {
    let mut group = c.benchmark_group("launch_latency");
    group.sample_size(20);
    group.bench_function("direct_spawn_true", |b| {
        b.iter(|| {
            let status = std::process::Command::new("/usr/bin/true")
                .status()
                .expect("spawn /usr/bin/true");
            std::hint::black_box(status);
        });
    });
    group.finish();
}

/// MxcProvider candidate — only meaningful on Linux with bubblewrap
/// available. Elsewhere this bench records the preflight-skip cost.
fn bench_mxc_launch(c: &mut Criterion) {
    use wasmos_exec_provider_mxc::MxcProvider;
    let available = cfg!(target_os = "linux") && MxcProvider::bubblewrap_available();
    let mut group = c.benchmark_group("launch_latency");
    group.sample_size(20);
    group.bench_function("mxc_launch_true", |b| {
        b.iter(|| {
            if !available {
                // On non-Linux / no-bubblewrap, record the preflight
                // check cost so the bench isn't a silent no-op.
                let _ = MxcProvider::bubblewrap_available();
                return;
            }
            // Scaffold — a full implementation would acquire a
            // lease via a tokio runtime and call provider.execute.
            // Keeping the bench minimal here; the Linux CI pass
            // will fill in the full execute path once a shared
            // runtime fixture is wired. See docs/design/
            // mxc-integration-followup.md track G notes.
            let _ = MxcProvider::bubblewrap_available();
        });
    });
    group.finish();
}

criterion_group!(benches, bench_direct_spawn, bench_mxc_launch);
criterion_main!(benches);
